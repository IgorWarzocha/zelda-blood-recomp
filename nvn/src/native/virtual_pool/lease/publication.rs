//! One canonical consumer observes native CPU writes around its whole batch.
//! The address-space lock excludes host access, not native execution: the guest
//! must still wait for canonical release before accessing GPU-owned bytes.
use super::*;
use std::ops::Range;

pub(in crate::native) struct PublishPage<'a> {
    pub offset: u64,
    pub expected: &'a [u8],
    pub previous_gpu: &'a [u8],
    pub gpu: &'a [u8],
    pub ownership_proof: Option<&'a ::memory::CpuWriteStamp>,
}

pub(in crate::native) struct PublishedPage {
    pub index: usize,
    pub proof: Option<::memory::CpuWriteStamp>,
}

pub(in crate::native) struct PublishedSource {
    pub offset: u64,
    pub address: u64,
    pub bytes: std::sync::Arc<Vec<u8>>,
    pub bytes_offset: usize,
    pub size: usize,
    pub proof: ::memory::CpuSourceStamp,
}

impl PublishedSource {
    pub const MAX_BYTES: usize = 1024 * 1024;
}

pub(in crate::native) struct PublishedPages {
    pub pages: Vec<PublishedPage>,
    pub sources: Vec<PublishedSource>,
    pub renewed: Vec<(usize, ::memory::CpuSourceStamp)>,
}

pub(in crate::native) struct PublishRenewal {
    pub offset: u64,
    pub size: u64,
    pub proof: ::memory::CpuSourceStamp,
}

/// One immutable GPU comparison for both renewal discovery and publication.
/// This is byte geometry only: backing and CPU ownership are checked at use.
pub(in crate::native) struct PublishPlan<'p, 'bytes> {
    pages: &'p [PublishPage<'bytes>],
    changed: Vec<PublishedPage>,
}

impl<'p, 'bytes> PublishPlan<'p, 'bytes> {
    pub(in crate::native) fn new(pages: &'p [PublishPage<'bytes>]) -> Result<Self, Error> {
        let _timing =
            crate::native::replay::phase_profile::Span::begin("buffer-publication", "page-diff");
        let mut changed = Vec::new();
        let mut previous_end = 0;
        for (index, page) in pages.iter().enumerate() {
            if page.expected.len() != page.gpu.len()
                || page.previous_gpu.len() != page.gpu.len()
                || page.offset < previous_end
                || page.gpu.is_empty()
            {
                return Err(Error::Argument.context("canonical publication page ordering/extent"));
            }
            previous_end = page
                .offset
                .checked_add(page.gpu.len() as u64)
                .ok_or(Error::Argument)?;
            if page.gpu != page.previous_gpu {
                changed.push(PublishedPage { index, proof: None });
            }
        }
        Ok(Self { pages, changed })
    }

    pub(in crate::native) fn changed_indices(&self) -> impl Iterator<Item = usize> + '_ {
        self.changed.iter().map(|page| page.index)
    }
}

impl BackingLease {
    pub(in crate::native) fn publish_gpu_pages(
        &self,
        plan: PublishPlan<'_, '_>,
        renewals: &[PublishRenewal],
    ) -> Result<PublishedPages, Error> {
        let PublishPlan {
            pages,
            changed: mut plans,
        } = plan;
        if plans.is_empty() {
            return Ok(PublishedPages {
                pages: plans,
                sources: Vec::new(),
                renewed: Vec::new(),
            });
        }
        let mut timing = crate::native::replay::phase_profile::Span::begin(
            "buffer-publication",
            "changed-coverage",
        );
        let mut coverage: Vec<Range<u64>> = Vec::new();
        for plan in &plans {
            let page = &pages[plan.index];
            let end = page
                .offset
                .checked_add(page.gpu.len() as u64)
                .ok_or(Error::Argument)?;
            if let Some(last) = coverage.last_mut().filter(|last| last.end == page.offset) {
                last.end = end;
            } else {
                coverage.push(page.offset..end);
            }
        }
        let mut sources = Vec::new();
        let mut renewed = Vec::new();
        match self {
            Self::Guest { memory, base, .. } => {
                timing.advance("CPU-before-observation");
                let mut memory = memory.lock().map_err(|_| Error::Argument)?;
                let mut before = ::memory::CpuWriteObservation::default();
                observe(&mut memory, *base, &coverage, &mut before)?;
                timing.advance("ownership-validation");
                // Validate every original page proof before any canonical store.
                // Same-value/ABA stores remain conflicts on the written page.
                for plan in &plans {
                    let page = &pages[plan.index];
                    let proof = page.ownership_proof.ok_or_else(|| {
                        Error::Unsupported(
                            "canonical GPU publication has no native CPU ownership proof".into(),
                        )
                    })?;
                    if !memory
                        .cpu_write_unchanged_observed(proof, &mut before)
                        .map_err(|e| observation_error("ownership", e))?
                    {
                        return Err(Error::ConcurrentWrite {
                            address: base.checked_add(page.offset).ok_or(Error::Argument)?,
                            size: page.gpu.len(),
                        });
                    }
                }
                // Retained earlier output may share these CPU epoch pages.
                // Validate its ORIGINAL proof before our own stores, under
                // this same AddressSpace lock. Invalid/ABA proofs stay stale.
                let mut valid_renewals = Vec::new();
                for (index, source) in renewals.iter().enumerate() {
                    if memory
                        .cpu_source_unchanged_range_observed(
                            &source.proof,
                            ::memory::GuestAddr::new(
                                base.checked_add(source.offset).ok_or(Error::Argument)?,
                            ),
                            source.size,
                            &mut before,
                        )
                        .map_err(|e| observation_error("retained-output", e))?
                    {
                        valid_renewals.push(index);
                    }
                }
                // One exact read per contiguous changed-page envelope, not one
                // process_vm_readv and allocation per 4 KiB baseline page.
                timing.advance("canonical-read-verify-merge");
                let mut at = 0;
                let mut merged = Vec::with_capacity(coverage.len());
                for region in &coverage {
                    let address = base.checked_add(region.start).ok_or(Error::Argument)?;
                    let size =
                        usize::try_from(region.end - region.start).map_err(|_| Error::Argument)?;
                    let mut current = Vec::new();
                    memory
                        .canonical_read_append(
                            ::memory::GuestAddr::new(address),
                            size,
                            &mut current,
                        )
                        .map_err(|_| missing(address, size as u64))?;
                    while at < plans.len() && pages[plans[at].index].offset < region.end {
                        let plan = &plans[at];
                        let page = &pages[plan.index];
                        let lo = usize::try_from(page.offset - region.start)
                            .map_err(|_| Error::Argument)?;
                        let current = &mut current[lo..lo + page.gpu.len()];
                        verify_gpu_bytes(page, current, *base)?;
                        merge_gpu_bytes(current, page.previous_gpu, page.gpu)?;
                        at += 1;
                    }
                    merged.push((address, current));
                }
                timing.advance("merged-canonical-stores");
                // These images retain CURRENT canonical bytes in every hole;
                // never bulk-copy the GPU envelope or its previous baseline.
                // All original page ownership proofs still precede all stores.
                for (address, current) in &merged {
                    memory
                        .canonical_write(::memory::GuestAddr::new(*address), current)
                        .map_err(|_| missing(*address, current.len() as u64))?;
                }
                // A separate fresh observation acknowledges only our completed,
                // validated stores. Never reuse the pre-store harvest here.
                timing.advance("CPU-after-observation");
                let mut after = ::memory::CpuWriteObservation::default();
                observe(&mut memory, *base, &coverage, &mut after)?;
                timing.advance("page-stamp-capture");
                for plan in &mut plans {
                    let page = &pages[plan.index];
                    let address = base.checked_add(page.offset).ok_or(Error::Argument)?;
                    plan.proof = Some(
                        memory
                            .cpu_write_stamp_observed(
                                ::memory::GuestAddr::new(address),
                                page.gpu.len() as u64,
                                &mut after,
                            )
                            .map_err(|e| observation_error("publication", e))?
                            .ok_or_else(|| {
                                Error::Unsupported(
                                    "canonical GPU publication lost native CPU observation".into(),
                                )
                            })?,
                    );
                }
                for index in valid_renewals {
                    let source = &renewals[index];
                    let address = base.checked_add(source.offset).ok_or(Error::Argument)?;
                    if let Some(proof) = memory
                        .cpu_source_stamp_observed(
                            ::memory::GuestAddr::new(address),
                            source.size,
                            &mut after,
                        )
                        .map_err(|e| observation_error("retained-output-after-store", e))?
                    {
                        renewed.push((index, proof));
                    }
                }
                // Share the exact stored CURRENT-hole-preserving image, not
                // GPU bytes or comparison baselines. Bounded proof fragments
                // keep a small later CPU edit from recopying the whole pool.
                for (address, current) in merged {
                    let bytes = std::sync::Arc::new(current);
                    for start in (0..bytes.len()).step_by(PublishedSource::MAX_BYTES) {
                        let size = (bytes.len() - start).min(PublishedSource::MAX_BYTES);
                        let at = address.checked_add(start as u64).ok_or(Error::Argument)?;
                        let proof = memory
                            .cpu_source_stamp_observed(
                                ::memory::GuestAddr::new(at),
                                size as u64,
                                &mut after,
                            )
                            .map_err(|e| observation_error("source", e))?
                            .ok_or_else(|| {
                                Error::Unsupported("published CPU source lost native proof".into())
                            })?;
                        sources.push(PublishedSource {
                            offset: at.checked_sub(*base).ok_or(Error::Argument)?,
                            address: at,
                            bytes: bytes.clone(),
                            bytes_offset: start,
                            size,
                            proof,
                        });
                    }
                }
            }
            Self::Physical(storage) => {
                timing.advance("physical-verify");
                let mut storage = storage.lock().map_err(|_| Error::Argument)?;
                for plan in &plans {
                    let page = &pages[plan.index];
                    let lo = usize::try_from(page.offset).map_err(|_| Error::Argument)?;
                    let hi = lo.checked_add(page.gpu.len()).ok_or(Error::Argument)?;
                    verify_gpu_bytes(page, storage.bytes.get(lo..hi).ok_or(Error::Argument)?, 0)?;
                }
                for plan in &plans {
                    let page = &pages[plan.index];
                    let lo = usize::try_from(page.offset).map_err(|_| Error::Argument)?;
                    storage.invalidate(page.offset, page.gpu.len() as u64)?;
                    merge_gpu_bytes(
                        &mut storage.bytes[lo..lo + page.gpu.len()],
                        page.previous_gpu,
                        page.gpu,
                    )?;
                }
            }
        }
        timing.resource(
            plans.len() as u64,
            coverage.iter().map(|r| r.end - r.start).sum(),
        );
        report(
            pages.len(),
            &plans,
            if matches!(self, Self::Guest { .. }) {
                coverage.len()
            } else {
                0
            },
        );
        Ok(PublishedPages {
            pages: plans,
            sources,
            renewed,
        })
    }
}

fn observe(
    memory: &mut ::memory::AddressSpace,
    base: u64,
    coverage: &[Range<u64>],
    observation: &mut ::memory::CpuWriteObservation,
) -> Result<(), Error> {
    for region in coverage {
        let address = base.checked_add(region.start).ok_or(Error::Argument)?;
        memory
            .cpu_write_stamp_observed(
                ::memory::GuestAddr::new(address),
                region.end - region.start,
                observation,
            )
            .map_err(|e| observation_error("batch", e))?
            .ok_or_else(|| {
                Error::Unsupported("canonical GPU batch lost native CPU observation".into())
            })?;
    }
    Ok(())
}

pub(in crate::native) fn merge_gpu_bytes(
    current: &mut [u8],
    previous: &[u8],
    gpu: &[u8],
) -> Result<(), Error> {
    if current.len() != gpu.len() || previous.len() != gpu.len() {
        return Err(Error::Argument.context("canonical GPU merge extent"));
    }
    // Straight-line byte selection permits vectorisation without constructing
    // millions of tiny run descriptors for densely changed float buffers.
    for ((current, previous), gpu) in current.iter_mut().zip(previous).zip(gpu) {
        *current = if previous != gpu { *gpu } else { *current };
    }
    Ok(())
}

pub(in crate::native) fn verify_gpu_bytes(
    page: &PublishPage<'_>,
    current: &[u8],
    base: u64,
) -> Result<(), Error> {
    if page.expected.len() != page.gpu.len()
        || page.previous_gpu.len() != page.gpu.len()
        || current.len() != page.gpu.len()
    {
        return Err(Error::Argument.context("canonical GPU comparison extent"));
    }
    if current == page.expected {
        return Ok(());
    }
    let mut lo = 0;
    while lo < page.gpu.len() {
        if page.gpu[lo] == page.previous_gpu[lo] {
            lo += 1;
            continue;
        }
        let mut hi = lo + 1;
        while hi < page.gpu.len() && page.gpu[hi] != page.previous_gpu[hi] {
            hi += 1;
        }
        if current[lo..hi] != page.expected[lo..hi] {
            let sample_end = hi.min(lo + 16);
            return Err(Error::ConcurrentWrite {
                address: base
                    .checked_add(page.offset)
                    .and_then(|a| a.checked_add(lo as u64))
                    .ok_or(Error::Argument)?,
                size: hi - lo,
            }.context(format!(
                "canonical GPU delta conflict storage_base={base:#x} fragment_offset={:#x} changed={lo:#x}..{hi:#x} sample_len={} current={:02x?} expected={:02x?} previous_gpu={:02x?} next_gpu={:02x?}",
                page.offset, sample_end - lo, &current[lo..sample_end],
                &page.expected[lo..sample_end], &page.previous_gpu[lo..sample_end],
                &page.gpu[lo..sample_end],
            )));
        }
        lo = hi;
    }
    Ok(())
}

fn observation_error(kind: &str, error: ::memory::Error) -> Error {
    Error::Unsupported(format!("canonical GPU {kind} observation failed: {error}"))
}

fn report(pages: usize, changed: &[PublishedPage], native_regions: usize) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static BATCHES: AtomicU64 = AtomicU64::new(0);
    static PAGES: AtomicU64 = AtomicU64::new(0);
    static CHANGED: AtomicU64 = AtomicU64::new(0);
    static REGIONS: AtomicU64 = AtomicU64::new(0);
    PAGES.fetch_add(pages as u64, Ordering::Relaxed);
    CHANGED.fetch_add(changed.len() as u64, Ordering::Relaxed);
    REGIONS.fetch_add(native_regions as u64, Ordering::Relaxed);
    let count = BATCHES.fetch_add(1, Ordering::Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!(
            "nvn: canonical buffer page batches={count} pages={} changed_pages={} native_changed_regions={}; fresh before/after CPU observations, original page ownership and exact byte masks retained",
            PAGES.load(Ordering::Relaxed),
            CHANGED.load(Ordering::Relaxed),
            REGIONS.load(Ordering::Relaxed)
        );
    }
}
