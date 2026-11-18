//! SDK visibility is an owned renderer loan, never a device wait under State.
use super::*;
use crate::native::{memory::u64_at, texture, texture_layout};
mod deferred;
mod native_guard;
mod publications;
pub(super) use deferred::CpuVisibilityFollowup;

enum Scope {
    All,
    Pool(u64),
    MappingRanges(Vec<(u64, u64)>),
    Range(u64, u64),
    CpuRanges(Vec<(u64, u64)>),
}

#[must_use]
pub enum CpuVisibilityAdmission {
    Ready,
    /// An actual renderer owner or overlapping submitted CPU publication must
    /// finish. Native faults retain their original reservation across retries.
    Busy,
    /// Canonical ownership is already retired. Release only these captured
    /// native guard generations, outside State and AddressSpace.
    Release(CpuVisibilityRelease),
    Work(VisibilityWork),
}
#[must_use]
pub struct CpuVisibilityRelease(Vec<(::memory::CpuGuard, u64, u64)>);

impl CpuVisibilityRelease {
    pub fn execute(self) -> Result<(), Error> {
        release_guards(&self.0)
    }
}

fn release_guards(guards: &[(::memory::CpuGuard, u64, u64)]) -> Result<(), Error> {
    for (guard, page, generation) in guards {
        guard
            .release(*page, ::memory::PAGE_SIZE, *generation)
            .map_err(|e| Error::Unsupported(format!("native CPU visibility release: {e}")))?;
    }
    Ok(())
}
#[must_use]
pub struct VisibilityWork {
    runtime: Runtime,
    epoch: ReplayEpoch,
    scope: Scope,
    access: Option<CpuAccess>,
    cpu_publication: Option<writers::CpuPublication>,
    guards: Vec<(::memory::CpuGuard, u64, u64)>,
    deferred: Option<crate::native::replay::SubmittedReplayParts>,
    textures: crate::native::replay::VisibilityTextures,
    release_only: bool,
    access_id: u64,
}
#[must_use]
pub struct VisibilityCompletion {
    work: VisibilityWork,
    result: Result<(), Error>,
}

impl VisibilityWork {
    pub fn execute(mut self) -> VisibilityCompletion {
        if self.release_only {
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.release_deferred()))
                    .unwrap_or_else(|_| {
                        Err(Error::Unsupported(
                            "GPU visibility materialization panicked".into(),
                        ))
                    });
            if let Err(error) = &result {
                self.runtime.fault_pending_writes(error.clone());
            }
            return VisibilityCompletion { work: self, result };
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            match &self.scope {
                Scope::All => self.runtime.materialize_canonical_prefix(true),
                Scope::Pool(object) => self.runtime.materialize_pool_visibility(*object),
                Scope::MappingRanges(ranges) => self.runtime.materialize_mapping_visibility(ranges),
                // Keep the canonical buffer-prefix frontier, but texture initialize
                // and texel IO need only their named images, not unrelated volumes.
                Scope::Range(address, size) => {
                    self.runtime.materialize_range_visibility(*address, *size)
                }
                Scope::CpuRanges(ranges) => {
                    let ranges = ranges.clone();
                    self.stage_cpu_ranges(&ranges)
                }
            }?;
            self.runtime.ensure_replay_healthy()?;
            // Applied prefixes release PTEs here. A deferred CPU prefix keeps
            // the guards until the completion worker has published its bytes.
            if self.deferred.is_none() {
                release_guards(&self.guards)?;
            }
            Ok(())
        }))
        .unwrap_or_else(|_| {
            Err(Error::Unsupported(
                "GPU visibility materialization panicked".into(),
            ))
        });
        if let Err(error) = &result {
            self.runtime.fault_pending_writes(error.clone());
        }
        VisibilityCompletion { work: self, result }
    }
}

impl Runtime {
    pub fn fault_visibility_release(&mut self, error: Error) {
        self.fault_replay_with(&error);
    }

    /// Reservations exclude newer overlapping writers, so clean CPU copies do
    /// not need to leave their virtual core merely to discover they are ready.
    pub fn cpu_access_needs_visibility(&self, access: &CpuAccess) -> Result<bool, Error> {
        if !self.cpu_access_ready(access)? {
            return Ok(true);
        }
        if self.cpu_access_has_guarded_pages(access)? {
            return Ok(true);
        }
        self.cpu_access_has_resident_textures(access)
    }

    pub fn take_cpu_visibility_work(
        &mut self,
        access: &CpuAccess,
    ) -> Result<CpuVisibilityAdmission, Error> {
        self.take_cpu_visibility(access, false)
    }

    fn take_cpu_visibility(
        &mut self,
        access: &CpuAccess,
        native_fault: bool,
    ) -> Result<CpuVisibilityAdmission, Error> {
        self.ensure_replay_healthy()?;
        if let Some(admission) = self.poll_deferred_cpu_visibility(access)? {
            return Ok(admission);
        }
        // The live reservation excludes newer overlapping GPU producers. This
        // check is valid even when another renderer loan is waiting for it.
        if !self.cpu_access_needs_visibility(access)? {
            self.clear_cpu_visibility_request(access)?;
            return Ok(CpuVisibilityAdmission::Ready);
        }
        let guarded = self.native_gpu_guard_active();
        if guarded
            && !native_fault
            && self.cpu_access_ready(access)?
            && !self.cpu_access_has_resident_textures(access)?
            && !self.cpu_access_has_buffer_owners(access)?
        {
            if self.request_cpu_visibility(access, false)?.is_none() {
                return Ok(CpuVisibilityAdmission::Busy);
            }
            let (_, guards) = self.native_visibility_pages(&self.cpu_access_ranges(access)?)?;
            self.clear_cpu_visibility_request(access)?;
            platform::frame_trace::event(
                "cpu_visibility_release",
                format_args!(
                    "access={} route=clean-guard pages={}",
                    access.id(),
                    guards.len()
                ),
            );
            return Ok(CpuVisibilityAdmission::Release(CpuVisibilityRelease(
                guards,
            )));
        }
        let mut publication = if guarded {
            let Some(publication) = self.request_cpu_visibility(access, true)? else {
                return Ok(CpuVisibilityAdmission::Busy);
            };
            Some(publication)
        } else {
            // Mutable imported backing has no native CPU-fault coherency path.
            // It retains its full-prefix publication and completion boundary.
            static NOTICE: std::sync::Once = std::sync::Once::new();
            NOTICE.call_once(|| eprintln!("nvn: unguarded CPU visibility retains full-prefix completion admission for mutable imported backing"));
            if self.completion_pending() {
                return Ok(CpuVisibilityAdmission::Busy);
            }
            None
        };
        if self.replay_in_flight() {
            return Ok(CpuVisibilityAdmission::Busy);
        }
        let ranges = self.cpu_access_ranges(access)?;
        let (mut pages, guards) = self.native_visibility_pages(&ranges)?;
        let mut neighbor_bytes = 0;
        if let Some(publication) = &mut publication
            && let Some((lease, neighbors)) = self.reserve_visibility_neighbors(access, &pages)?
        {
            publication.neighbor_lease = Some(lease.into());
            neighbor_bytes = neighbors.iter().map(|(lo, hi)| hi - lo).sum::<u64>();
            pages.extend(neighbors.into_iter().map(|(lo, hi)| (lo, hi - lo)));
            pages.sort_unstable();
            let mut used = 0usize;
            for next in 0..pages.len() {
                let (start, size) = pages[next];
                if used > 0 && start <= pages[used - 1].0 + pages[used - 1].1 {
                    let (lo, len) = &mut pages[used - 1];
                    *len = (*len).max(start + size - *lo);
                } else {
                    pages[used] = (start, size);
                    used += 1;
                }
            }
            pages.truncate(used);
        }
        // The original reservation covers the actual access and its producer
        // dependency; the optional independent lease only batches guard
        // neighbors with no unresolved prerequisite.
        let mut work = self.loan_visibility_work(Scope::CpuRanges(pages))?;
        work.access_id = access.id();
        platform::frame_trace::event(
            "cpu_visibility_stage",
            format_args!(
                "access={} epoch={} route={} neighbor_bytes={neighbor_bytes}",
                access.id(),
                work.epoch.0,
                if native_fault { "native-fault" } else { "sdk" },
            ),
        );
        if let Some(mut publication) = publication {
            self.begin_cpu_publication(work.epoch, &mut publication)?;
            work.cpu_publication = Some(publication);
            static LOANS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let count = LOANS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            if count.is_power_of_two() {
                eprintln!(
                    "nvn: producer-specific CPU visibility loans={count} captured_producer={:?} ranges={} prefixes_pending={}; exact reservations, submitted publication conflicts and fault proofs retained",
                    access.replay_epoch(),
                    ranges.len(),
                    self.asynchronous.submitted.len()
                        + usize::from(self.asynchronous.completion_in_flight.is_some())
                );
            }
        }
        work.guards = guards;
        Ok(CpuVisibilityAdmission::Work(work))
    }

    pub fn take_preparation_visibility_work(
        &mut self,
        id: u64,
    ) -> Result<CpuVisibilityAdmission, Error> {
        self.ensure_replay_healthy()?;
        let preparation = self
            .asynchronous
            .preparing
            .get(&id)
            .ok_or(Error::Argument)?;
        if preparation
            .cpu_waits
            .iter()
            .any(|&ticket| !self.ticket_done(ticket))
        {
            return Ok(CpuVisibilityAdmission::Busy);
        }
        if preparation.access.is_none() {
            let ranges = preparation.cpu_ranges.clone();
            let access = self.reserve_cpu_access(&ranges)?;
            self.asynchronous
                .preparing
                .get_mut(&id)
                .ok_or(Error::Argument)?
                .access = Some(access);
        }
        let access = self
            .asynchronous
            .preparing
            .get_mut(&id)
            .ok_or(Error::Argument)?
            .access
            .take()
            .ok_or(Error::Argument)?;
        let result = self.take_cpu_visibility_work(&access);
        self.asynchronous
            .preparing
            .get_mut(&id)
            .ok_or(Error::Argument)?
            .access = Some(access);
        result
    }

    fn loan_visibility_work(&mut self, scope: Scope) -> Result<VisibilityWork, Error> {
        if self.renderer.is_none() {
            return Err(Error::Unsupported(
                "CPU visibility has no renderer owner".into(),
            ));
        }
        let epoch = self.begin_pending_writes(&[])?.ok_or(Error::Argument)?;
        let mut runtime = self.replay_facade();
        runtime.canonical_completion = true;
        runtime.renderer = self.renderer.take();
        self.asynchronous.in_flight = Some(epoch);
        Ok(VisibilityWork {
            runtime,
            epoch,
            scope,
            access: None,
            cpu_publication: None,
            guards: Vec::new(),
            deferred: None,
            textures: Default::default(),
            release_only: false,
            access_id: 0,
        })
    }

    pub fn take_visibility_work(
        &mut self,
        name: &str,
        cpu: &cpu::Cpu,
    ) -> Result<Option<VisibilityWork>, Error> {
        if self.replay_in_flight() || self.completion_pending() {
            return Ok(None);
        }
        let scope = match name {
            "nvnMemoryPoolMapVirtual" if self.native_gpu_guard_active() => {
                let info = match self.pool_info(cpu.x[0]) {
                    Ok(info) if info.flags & 0x200 != 0 => info,
                    Ok(_) | Err(Error::Object(_)) => return Ok(None),
                    Err(error) => return Err(error),
                };
                let count = cpu.x[1] as u32 as i32;
                if count <= 0 || cpu.x[2] == 0 {
                    return Ok(None);
                }
                let size = (count as usize).checked_mul(40).ok_or(Error::Argument)?;
                if !self
                    .memory
                    .lock()
                    .map_err(|_| Error::Argument)?
                    .readable(::memory::GuestAddr::new(cpu.x[2]), size as u64)
                {
                    return Err(Error::Memory {
                        address: cpu.x[2],
                        size,
                    });
                }
                let bytes = self.read(cpu.x[2], size)?;
                let mut ranges = Vec::new();
                for request in bytes.chunks_exact(40) {
                    let offset = u64_at(request, 16);
                    let size = u64_at(request, 24);
                    if offset.checked_add(size).is_none_or(|end| end > info.size) {
                        return Ok(None); // The API rejects the invalid mapping without mutation.
                    }
                    ranges.push((info.base.checked_add(offset).ok_or(Error::Argument)?, size));
                }
                Scope::MappingRanges(ranges)
            }
            "nvnMemoryPoolInitialize" | "nvnMemoryPoolFinalize" | "nvnMemoryPoolMapVirtual" => {
                if self.native_gpu_guard_active() {
                    match self.pool_info(cpu.x[0]) {
                        Ok(_) => Scope::Pool(cpu.x[0]),
                        Err(Error::Object(_)) => return Ok(None),
                        Err(error) => return Err(error),
                    }
                } else {
                    Scope::All
                }
            }
            "nvnTextureInitialize" => {
                let builder = self.read(cpu.x[1], 88)?;
                if u64_at(&builder, 80) == 0 {
                    return Ok(None);
                }
                let desc = texture::description(&builder[8..48]);
                let layout = texture_layout::layout(&desc)
                    .map_err(|e| Error::Unsupported(format!("texture visibility layout: {e:?}")))?;
                let (base, _) = self.pool(u64_at(&builder, 48))?;
                Scope::Range(
                    base.checked_add(u64_at(&builder, 56))
                        .ok_or(Error::Argument)?,
                    layout.size,
                )
            }
            "nvnTextureReadTexels"
            | "nvnTextureReadTexelsStrided"
            | "nvnTextureWriteTexels"
            | "nvnTextureWriteTexelsStrided"
            | "nvnTextureFlushTexels"
            | "nvnTextureInvalidateTexels" => {
                let object = self.read(cpu.x[0], 128)?;
                let texture = self
                    .textures
                    .get(&u64_at(&object, 120))
                    .ok_or(Error::Object(cpu.x[0]))?;
                let size = texture.layout.size;
                Scope::Range(texture.storage, size)
            }
            _ => return Ok(None),
        };
        if !self
            .renderer
            .as_ref()
            .is_some_and(|r| r.has_dirty_textures() || r.has_dirty_buffers())
        {
            return Ok(None);
        }
        Ok(Some(self.loan_visibility_work(scope)?))
    }

    pub fn commit_visibility_work(
        &mut self,
        completion: VisibilityCompletion,
    ) -> Result<(), Error> {
        let VisibilityCompletion { mut work, result } = completion;
        if self.asynchronous.in_flight != Some(work.epoch) {
            self.fault_replay_with(&Error::Argument);
            return Err(Error::Argument);
        }
        self.renderer = work.runtime.renderer.take();
        self.asynchronous.in_flight = None;
        if let Err(error) = result {
            self.fault_replay_with(&error);
            return Err(error);
        }
        if work.release_only {
            drop(work.access.take());
            self.asynchronous.reclamation_generation =
                self.asynchronous.reclamation_generation.wrapping_add(1);
            return Ok(());
        }
        if let Some(parts) = work.deferred.take() {
            self.finish_recording_writes(work.epoch)?;
            let result = self
                .enqueue_deferred_cpu_visibility(&mut work, parts)
                .and_then(|_| self.retain_native_visibility_access(&mut work));
            if let Err(error) = result {
                self.fault_replay_with(&error);
                return Err(error);
            }
            return Ok(());
        }
        self.finish_recording_writes(work.epoch)?;
        if let Some(publication) = work.cpu_publication.take() {
            if let Err(error) = self.complete_cpu_publication(work.epoch, publication) {
                self.fault_replay_with(&error);
                return Err(error);
            }
            self.asynchronous.complete_visibility_epoch(work.epoch);
        } else {
            self.complete_pending_writes_through(work.epoch)?;
            self.asynchronous.complete_replay_through(work.epoch);
        }
        drop(work.access.take());
        self.asynchronous.reclamation_generation =
            self.asynchronous.reclamation_generation.wrapping_add(1);
        Ok(())
    }
}
