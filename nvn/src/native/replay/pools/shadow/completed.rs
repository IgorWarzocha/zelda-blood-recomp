//! Retired native output is an immutable copy source, never live ownership.
use super::*;
use crate::native::asynchronous::CapturedInputPart;
mod renewal;
mod store;
pub(super) use store::Cache;

#[derive(Clone)]
pub(super) struct Fragment {
    pub(super) range: Range<usize>,
    pub(super) version: u64,
    pub(super) proof: Option<::memory::CpuSourceStamp>,
}

pub(super) struct Source {
    range: Range<usize>,
    bytes: Arc<Vec<u8>>,
    fragments: Vec<Fragment>,
}

impl Shadow {
    pub(super) fn retain_completed(
        &self,
        state: &mut State,
        writer: u64,
        range: Range<usize>,
        bytes: &[u8],
        payload: &mut Option<Arc<Vec<u8>>>,
    ) -> Result<(), Error> {
        let mut fragments = Vec::new();
        let output_versions = &state
            .publications
            .get(&writer)
            .ok_or(Error::Argument)?
            .output_versions;
        for (output, version) in output_versions {
            let page = self.page_start(output.start);
            let baseline = state.pages.get(&page).ok_or(Error::Argument)?;
            if output.start < range.start
                || output.end > range.end
                || output.is_empty()
                || output.end > page + baseline.canonical.len()
            {
                return Err(Error::Argument);
            }
            fragments.push(Fragment {
                range: output.clone(),
                version: *version,
                proof: None,
            });
        }
        if let BackingLease::Guest { memory, base, .. } = &self.backing {
            let mut memory = memory.lock().map_err(|_| Error::Argument)?;
            let mut observation = ::memory::CpuWriteObservation::default();
            memory
                .cpu_write_stamp_observed(
                    ::memory::GuestAddr::new(*base + range.start as u64),
                    range.len() as u64,
                    &mut observation,
                )
                .map_err(|_| Error::Argument)?;
            let mut validated = Vec::new();
            for mut fragment in fragments {
                // Changed pages carry the checked post-store proof. Unchanged
                // pages must still validate their ORIGINAL producer proof: a fresh
                // source stamp without that validation would acknowledge an
                // intervening native CPU store. Source stamps distinguish exact
                // canonical intervals from page-granular native/host stores.
                let page = self.page_start(fragment.range.start);
                let original = &state
                    .pages
                    .get(&page)
                    .ok_or(Error::Argument)?
                    .ownership_proof;
                let valid = match original {
                    Some(proof) => memory
                        .cpu_write_unchanged_observed(proof, &mut observation)
                        .map_err(|_| Error::Argument)?,
                    None => false,
                };
                if valid {
                    fragment.proof = memory
                        .cpu_source_stamp_observed(
                            ::memory::GuestAddr::new(*base + fragment.range.start as u64),
                            fragment.range.len() as u64,
                            &mut observation,
                        )
                        .map_err(|_| Error::Argument)?;
                    if fragment.proof.is_none() {
                        continue;
                    }
                    validated.push(fragment);
                }
            }
            fragments = validated;
        }
        if fragments.is_empty() {
            return Ok(());
        }
        let overwritten = &state
            .publications
            .get(&writer)
            .ok_or(Error::Argument)?
            .resident_overwrites;
        let resident: Vec<_> = fragments
            .iter()
            .flat_map(|fragment| {
                super::publication::uncovered(fragment.range.clone(), overwritten)
                    .into_iter()
                    .map(|range| Fragment {
                        range,
                        ..fragment.clone()
                    })
            })
            .collect();
        state.resident.retain(&resident);
        let pages: Vec<_> = fragments
            .iter()
            .map(|f| self.page_start(f.range.start))
            .collect();
        let evicted = state.completed.insert(
            Source {
                range,
                bytes: payload
                    .get_or_insert_with(|| Arc::new(bytes.to_vec()))
                    .clone(),
                fragments,
            },
            pages,
        )?;
        report("retained", self.span.serial, bytes.len(), evicted);
        Ok(())
    }

    pub(in crate::native::replay) fn completed_inputs(
        &self,
        runtime: &Runtime,
        spans: &[Span],
    ) -> Result<Vec<CapturedInputPart>, Error> {
        let state = self.state.lock().map_err(|_| Error::Argument)?;
        let mut valid: Vec<CapturedInputPart> = Vec::new();
        for (part, _) in self.completed_generation_parts(runtime, spans, &state)? {
            if let Some(last) = valid.last_mut()
                && last.output.end == part.output.start
                && Arc::ptr_eq(&last.bytes, &part.bytes)
                && last.offset + (last.output.end - last.output.start) as usize == part.offset
            {
                last.output.end = part.output.end;
            } else {
                valid.push(part);
            }
        }
        Ok(valid)
    }

    pub(super) fn completed_generation_parts(
        &self,
        runtime: &Runtime,
        spans: &[Span],
        state: &State,
    ) -> Result<Vec<(CapturedInputPart, u64)>, Error> {
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let mut parts = Vec::new();
        let mut base = 0;
        for span in spans {
            let coordinates = if span.serial == self.span.serial {
                Some((0, span.offset))
            } else {
                self.span
                    .cpu_address
                    .zip(span.cpu_address)
                    .map(|(owner, address)| (owner, address))
            };
            if let Some((source_base, target)) = coordinates {
                let lo = target.saturating_sub(source_base) as usize;
                let hi = target.saturating_add(span.size).saturating_sub(source_base) as usize;
                for source in state.completed.sources(self.page_start(lo)..hi)? {
                    let start = source
                        .fragments
                        .partition_point(|f| source_base + f.range.end as u64 <= target);
                    for fragment in source.fragments[start..]
                        .iter()
                        .take_while(|f| source_base + (f.range.start as u64) < target + span.size)
                    {
                        let lo = target.max(source_base + fragment.range.start as u64);
                        let hi = (target + span.size).min(source_base + fragment.range.end as u64);
                        if lo >= hi {
                            continue;
                        }
                        parts.push((
                            CapturedInputPart {
                                output: base + lo - target..base + hi - target,
                                bytes: source.bytes.clone(),
                                offset: (lo - source_base) as usize - source.range.start,
                                cpu_changed: false,
                                completed_gpu: true,
                            },
                            fragment.proof.clone(),
                            fragment.version,
                            lo - source_base,
                            hi - source_base,
                        ));
                    }
                }
            }
            base += span.size;
        }
        // Snapshot fragments were split at exact lineage boundaries. Each
        // saved version is uniform over its original fragment, so clipping
        // cannot confuse a neighbour's larger epoch with this scalar's proof.
        let ranges: Vec<_> = parts.iter().map(|p| (p.3, p.4 - p.3)).collect();
        parts = parts
            .into_iter()
            .zip(runtime.native_content_versions(self.span.serial, &ranges)?)
            .filter_map(|(part, version)| (part.2 == version).then_some(part))
            .collect();
        // Event handling takes visibility before AddressSpace. Never hold the
        // memory lock while querying mutation versions in the other direction.
        if let BackingLease::Guest { memory, base, .. } = &self.backing {
            let mut memory = memory.lock().map_err(|_| Error::Argument)?;
            let mut observation = ::memory::CpuWriteObservation::default();
            let mut coverage: Vec<_> = parts.iter().map(|p| p.3 as usize..p.4 as usize).collect();
            union(&mut coverage);
            for range in coverage {
                memory
                    .cpu_write_stamp_observed(
                        ::memory::GuestAddr::new(*base + range.start as u64),
                        range.len() as u64,
                        &mut observation,
                    )
                    .map_err(|_| Error::Argument)?;
            }
            let mut validated = Vec::new();
            for part in parts {
                if let Some(proof) = &part.1
                    && memory
                        .cpu_source_unchanged_range_observed(
                            proof,
                            ::memory::GuestAddr::new(*base + part.3),
                            part.4 - part.3,
                            &mut observation,
                        )
                        .map_err(|_| Error::Argument)?
                {
                    validated.push(part);
                }
            }
            parts = validated;
        }
        let ranges: Vec<_> = parts.iter().map(|p| (p.3, p.4 - p.3)).collect();
        let mut valid = Vec::new();
        for ((part, _, version, _, _), current) in parts
            .into_iter()
            .zip(runtime.native_content_versions(self.span.serial, &ranges)?)
        {
            if current == version {
                valid.push((part, version));
            }
        }
        if !valid.is_empty() {
            report(
                "available",
                self.span.serial,
                valid
                    .iter()
                    .map(|(p, _)| (p.output.end - p.output.start) as usize)
                    .sum(),
                0,
            );
        }
        Ok(valid)
    }
}

fn report(kind: &'static str, serial: u64, bytes: usize, evicted: usize) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static RETAINED: AtomicU64 = AtomicU64::new(0);
    static AVAILABLE: AtomicU64 = AtomicU64::new(0);
    let counter = if kind == "retained" {
        &RETAINED
    } else {
        &AVAILABLE
    };
    let count = counter.fetch_add(1, Relaxed) + 1;
    if count.is_power_of_two() || evicted != 0 && count <= 64 {
        eprintln!(
            "nvn: completed native copy source {kind} count={count} backing={serial} bytes={bytes} evicted_envelopes={evicted}; exact fault-checked output and original/post-store CPU proof plus mutation version, not CPU authority or persistent writer ownership"
        );
    }
}
