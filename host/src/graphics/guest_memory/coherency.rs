//! Guest RAM remains canonical for CPU writes. Submitted GPU writes keep
//! ownership of exact buffer bytes, protecting their enclosing native pages.
mod authority;
pub(super) use authority::Authority;
use authority::{PendingWrites, State};
mod capture;
mod events;
pub(in crate::graphics) use events::EventValue;
mod fault_release;
mod first_write;
mod image_seed;
mod input_trace;
mod lineage;
mod observer_probe;
mod operand;
pub(super) use operand::PreviewWord;
pub(in crate::graphics) use operand::Sample;
mod plan;
pub(in crate::graphics) use plan::{
    BoundGate, IssuePlan, IssuePreparation, PlanProjection, PreparedIssue,
};
mod publication;
mod seed;
mod sources;
mod staging;
use super::super::native_backend::{SharedDevice, lock_device};
use super::{
    pool::Pool,
    raw_words::{SmallSeeds, WordLoan},
    residency::ImagePage,
    *,
};
use crate::{active, map::SharedSpace};
use memory::{CpuSourceStamp, CpuWriteObservation, GuestAddr, PAGE_SIZE};
use publication::ReadyPage;
pub(in crate::graphics) use publication::{NativeRawPage, NativeRawPublication, PagePublication};
use staging::Staging;
use std::{collections::BTreeMap, ops::Range, sync::Arc};

#[derive(Default)]
pub(super) struct Coherence {
    sources: sources::Sources,
    pub(super) authority: Authority,
    plans: plan::Plans,
    small_seeds: SmallSeeds,
    fault_releases: fault_release::Demand,
    first_write: first_write::Policy,
    capture_holes: Vec<(usize, Range<u64>)>,
}

#[derive(Clone)]
struct Backing(Arc<Pool>);

#[derive(Clone)]
struct WriteReceipt(nvn::Submission);

impl PartialEq for WriteReceipt {
    fn eq(&self, other: &Self) -> bool {
        self.0.value() == other.0.value()
    }
}
impl PartialEq for Backing {
    fn eq(&self, other: &Self) -> bool {
        self.0.serial == other.0.serial
    }
}

#[derive(Clone)]
pub(super) struct CpuSpan {
    pub(super) pool: Arc<Pool>,
    pub(super) range: Range<u64>,
}

impl CpuSpan {
    fn size(&self) -> u64 {
        self.range.end - self.range.start
    }
}

fn shared_space() -> SharedSpace {
    active::with_rest(|rest| rest.space.clone())
}

fn locked_space(
    space: &SharedSpace,
) -> Result<std::sync::MutexGuard<'_, memory::AddressSpace>, BootFault> {
    space
        .lock()
        .map_err(|_| BootFault::Poisoned { what: "memory" })
}

fn mem(detail: memory::Error) -> BootFault {
    BootFault::Memory { detail }
}

impl Coherence {
    pub fn retire(&mut self, serial: u64) -> Result<(), BootFault> {
        if self.first_write.owns_pool(serial) {
            active::with_space(|space| {
                self.first_write.retire_pool(space, serial);
                Ok(())
            })
            .map_err(mem)?;
        } else {
            self.first_write.forget_pool(serial);
        }
        self.sources.retire(serial);
        self.plans.retire(serial);
        self.fault_releases.retire(serial);
        Ok(())
    }

    pub(super) fn retire_image_plans(&mut self, surfaces: &std::collections::HashSet<u64>) {
        self.plans.retire_images(surfaces);
    }

    fn commit_seed(&mut self, updates: sources::Updates) {
        let mut pending = sources::Sources::default();
        pending.stage(updates);
        self.sources.commit(pending);
    }

    fn release_unsubmitted(
        space: &memory::AddressSpace,
        new: &[(Range<u64>, u64)],
    ) -> Result<(), BootFault> {
        if new.is_empty() {
            return Ok(());
        }
        let guard = space
            .cpu_guard()
            .ok_or_else(|| fault("missing NVN CPU guard"))?;
        for (span, generation) in new {
            if !guard
                .release(span.start, span.end - span.start, *generation)
                .map_err(fault)?
            {
                return Err(fault(("NVN guard changed before rollback", span.start)));
            }
        }
        Ok(())
    }

    pub fn upload(
        &mut self,
        aliases: &mut residency::Aliases,
        device: &mut nvn::Device,
        pool: &Arc<Pool>,
        start: u64,
        size: u64,
    ) -> Result<(), BootFault> {
        let _flush =
            platform::frame_trace::Span::begin("nvn_mapped_flush", format_args!("bytes={size}"));
        let space = shared_space();
        let mut staged = Staging::new(device);
        let physical = pool.cpu_slice(start, size)?.address();
        // The CPU witness alone cannot prove that the GPU kept its copy.
        let retained = aliases.cpu_seed_covers(physical..add(physical, size)?);
        let mut memory = locked_space(&space)?;
        let mut observation = memory.cpu_write_observation();
        self.capture(
            &mut memory,
            pool,
            start..add(start, size)?,
            !retained,
            &mut observation,
            &mut staged,
        )?;
        drop(memory);
        if platform::frame_trace::event_enabled("nvn_flush_capture") {
            platform::frame_trace::event(
                "nvn_flush_capture",
                format_args!(
                    "bytes={size} reused={} copied={} direct={}",
                    staged.reused_bytes,
                    staged.copied(),
                    staged.direct_bytes,
                ),
            );
        }
        if let Some(seed) = self.seed(device, &space, staged)? {
            aliases.revoke_cpu_seeds(&seed.physical);
            if !seed.admit_mapped(device)? {
                let receipt = device.submit(&[seed.record(device)?]).map_err(fault)?;
                seed.trace_video(&receipt);
            }
            // The seed now belongs to the device's ordered graphics prefix.
            // Later CPU decisions can use the captured payload. A native raw
            // consumer cannot pass the retained transfers at physical issue.
            aliases.apply_cpu_seeds(&seed.physical);
            self.commit_seed(seed.stamps);
        }
        Ok(())
    }
}

impl Resources {
    pub(in crate::graphics) fn finish_fault_cut_probe(&self, fault: memory::CpuGuardFault) {
        self.coherence.authority.finish_fault_probe(fault);
    }
    pub(in crate::graphics) fn canonical_operand(&self, address: u64, size: u64) -> bool {
        self.coherence.authority.canonical_operand(address, size)
    }

    #[track_caller]
    pub(in crate::graphics) fn begin_cpu_fault(
        &mut self,
        device: &mut nvn::Device,
        page: memory::CpuGuardFault,
    ) -> Result<(Option<PagePublication>, u64), BootFault> {
        let address = page.address;
        let first_end = add(address, PAGE_SIZE)?;
        let mut end = first_end;
        if page.max_bytes > PAGE_SIZE {
            let state = self.coherence.authority.lock()?;
            let limit = add(address, page.max_bytes)?;
            if let Some((span, generation)) = state.guards.overlaps(address..limit).next()
                && span.start == address
                && *generation == page.generation
            {
                // A guard survives subsequent writes. Equal guard generations
                // alone must not make this CPU fault wait for a later producer
                // on a neighbouring page. Observe only one receipt's prefix.
                if let Some((written, _)) = state.versions.overlaps(address..span.end).next()
                    && written.start == address
                {
                    end = written.end;
                    let window = memory::CpuGuardFault::OBSERVATION_WINDOW_BYTES;
                    if end - address > window {
                        // A stream hint can widen only one physical linear
                        // DMA source, never fragmented or converted images.
                        // The original guard and writer already cap the end.
                        let raw_end = state
                            .raw
                            .overlaps(address..end)
                            .next()
                            .filter(|(raw, owner)| {
                                raw.start == address
                                    && owner.0.has_mapped_raw()
                                    && !owner.0.direct_publication(false)
                            })
                            .map_or(address, |(raw, _)| raw.end / PAGE_SIZE * PAGE_SIZE);
                        let image_start = state
                            .images
                            .range(address..end)
                            .find(|(_, entries)| !entries.is_empty())
                            .map_or(end, |(&page, _)| page);
                        // Preserve the ordinary window when the candidate
                        // cannot supply even that prefix as one raw source.
                        end = raw_end.min(image_start).max(address + window);
                    }
                }
            }
        }
        let bytes = end - address;
        trace_cpu_observation(
            if page.write {
                "native_write_fault"
            } else {
                "native_read_fault"
            },
            std::panic::Location::caller(),
            address,
            bytes,
        );
        let scopes = publication::scopes([(address, bytes)])?;
        Ok((
            self.begin_observation(device, scopes, Some(address), !page.write)?,
            bytes,
        ))
    }

    #[track_caller]
    pub(in crate::graphics) fn begin_cpu_range(
        &mut self,
        device: &mut nvn::Device,
        _space: &SharedSpace,
        address: u64,
        size: u64,
    ) -> Result<Option<PagePublication>, BootFault> {
        trace_cpu_observation(
            "native_range",
            std::panic::Location::caller(),
            address,
            size,
        );
        self.begin_publication(device, address, size)
    }

    pub(in crate::graphics) fn commit_cpu_page(
        &mut self,
        space: &SharedSpace,
        ready: ReadyPage,
    ) -> Result<bool, BootFault> {
        self.coherence
            .commit_publication(&mut self.aliases, space, ready)
    }

    pub(in crate::graphics) fn commit_cpu_page_under(
        &mut self,
        memory: &mut memory::AddressSpace,
        ready: ReadyPage,
    ) -> Result<bool, BootFault> {
        self.coherence
            .commit_publication_under(&mut self.aliases, memory, ready)
    }

    pub(in crate::graphics) fn finish_cpu_publication(
        publication: PagePublication,
        owner: &SharedDevice,
        space: &SharedSpace,
        address: u64,
        size: u64,
    ) -> Result<(), BootFault> {
        Self::finish_scopes(
            publication,
            owner,
            space,
            publication::scopes([(address, size)])?,
        )
    }

    fn finish_scopes(
        mut publication: PagePublication,
        owner: &SharedDevice,
        space: &SharedSpace,
        scopes: Vec<Range<u64>>,
    ) -> Result<(), BootFault> {
        loop {
            let ready = publication.finish()?;
            let mut guest = lock_device(owner)?;
            if guest.resources.commit_cpu_page(space, ready)? {
                return Ok(());
            }
            let GuestDevice {
                resources, device, ..
            } = &mut *guest;
            let Some(next) = resources.begin_scopes(device, scopes.clone())? else {
                return Ok(());
            };
            publication = next;
        }
    }

    /// Cache invalidation does not consume bytes or complete a GPU producer.
    /// Native accesses fault through the original page guard; SDK/HLE operands
    /// are admitted at their actual CPU reader before taking owner locks.
    pub(super) fn invalidate_cpu_range(
        &self,
        call: &mut Call<'_>,
        address: u64,
        bytes: u64,
    ) -> Result<(), BootFault> {
        let lazy =
            crate::active::with_space(|memory| Ok(memory.cpu_guard().is_some())).map_err(mem)?;
        platform::frame_trace::event(
            "nvn_mapped_invalidate",
            format_args!("address={address} bytes={bytes} lazy={lazy}"),
        );
        if !lazy {
            // A host without native page guards must retain eager visibility.
            self.observe(call, [(address, bytes)], false)?;
        }
        Ok(())
    }

    #[track_caller]
    pub(super) fn observe<const N: usize>(
        &self,
        call: &mut Call<'_>,
        ranges: [(u64, u64); N],
        retry: bool,
    ) -> Result<bool, BootFault> {
        self.observe_spans(call, ranges, retry)
    }

    #[track_caller]
    pub(super) fn observe_spans(
        &self,
        call: &mut Call<'_>,
        ranges: impl IntoIterator<Item = (u64, u64)>,
        retry: bool,
    ) -> Result<bool, BootFault> {
        let origin = std::panic::Location::caller();
        let wanted = publication::scopes(ranges)?;
        if {
            let state = self.coherence.authority.lock()?;
            wanted
                .iter()
                .all(|scope| state.guards.overlaps(scope.clone()).next().is_none())
        } {
            return Ok(false);
        }
        let (space, owner) =
            active::with_rest(|rest| (rest.space.clone(), rest.native_graphics.clone()));
        let publish = move || {
            for scope in &wanted {
                trace_cpu_observation("sdk_observe", origin, scope.start, scope.end - scope.start);
            }
            let work = {
                let mut guest = lock_device(&owner)?;
                let GuestDevice {
                    resources, device, ..
                } = &mut *guest;
                resources.begin_scopes(device, wanted.clone())?
            };
            match work {
                Some(publication) => Self::finish_scopes(publication, &owner, &space, wanted),
                None => Ok(()),
            }
        };
        if retry {
            call.defer_host_retry(publish)?;
        } else {
            call.defer_host(move || publish().map(|()| None))?;
        }
        Ok(true)
    }
}

fn trace_cpu_observation(
    kind: &str,
    caller: &'static std::panic::Location<'static>,
    address: u64,
    bytes: u64,
) {
    if platform::frame_trace::event_enabled("nvn_cpu_observation_origin") {
        platform::frame_trace::event(
            "nvn_cpu_observation_origin",
            format_args!("kind={kind} caller={caller} address={address} bytes={bytes}"),
        );
    }
}
