//! SDK visibility is an owned renderer loan, never a device wait under State.
use super::*;
use crate::native::{memory::u64_at, texture, texture_layout};

enum Scope {
    All,
    Pool(u64),
    MappingRanges(Vec<(u64, u64)>),
    Range(u64, u64),
    CpuPrefix,
    CpuRanges(Vec<(u64, u64)>),
}

#[must_use]
pub enum CpuVisibilityAdmission {
    Ready,
    /// Only an actual replay/physical-completion/visibility owner can make
    /// progress; its normal commit wakes the host. Taking Busy queues nothing.
    Busy,
    Work(VisibilityWork),
}
#[must_use]
pub struct VisibilityWork {
    runtime: Runtime,
    epoch: ReplayEpoch,
    scope: Scope,
}
#[must_use]
pub struct VisibilityCompletion {
    work: VisibilityWork,
    result: Result<(), Error>,
}

impl VisibilityWork {
    pub fn execute(mut self) -> VisibilityCompletion {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match &self.scope {
            Scope::All => self.runtime.materialize_canonical_prefix(true),
            Scope::Pool(object) => self.runtime.materialize_pool_visibility(*object),
            Scope::MappingRanges(ranges) => self.runtime.materialize_mapping_visibility(ranges),
            // Texture initialize and texel IO name one storage range. Publishing
            // every dirty image here fence-waits unrelated volumes (a 3D fog
            // target is copied in full) on the load and on later streaming.
            Scope::Range(address, size) => self.runtime.materialize_gpu_textures(*address, *size),
            Scope::CpuPrefix => self.runtime.materialize_canonical_prefix(false),
            Scope::CpuRanges(ranges) => {
                self.runtime
                    .materialize_canonical_prefix(false)
                    .and_then(|_| {
                        ranges.iter().try_for_each(|&(address, size)| {
                            self.runtime.materialize_cpu_textures(address, size)
                        })
                    })
            }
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
    /// Reservations exclude newer overlapping writers, so clean CPU copies do
    /// not need to leave their virtual core merely to discover they are ready.
    pub fn cpu_access_needs_visibility(&self, access: &CpuAccess) -> Result<bool, Error> {
        if !self.cpu_access_ready(access)? {
            return Ok(true);
        }
        if !self.experiment_c_texture_fence_policy() {
            return Ok(false);
        }
        self.cpu_access_has_resident_textures(access)
    }

    pub fn take_cpu_visibility_work(
        &mut self,
        access: &CpuAccess,
    ) -> Result<CpuVisibilityAdmission, Error> {
        self.ensure_replay_healthy()?;
        // The live reservation excludes newer overlapping GPU producers. This
        // check is valid even when another renderer loan is waiting for it.
        let experiment = self.experiment_c_texture_fence_policy();
        if !self.cpu_access_needs_visibility(access)? {
            return Ok(CpuVisibilityAdmission::Ready);
        }
        if self.replay_in_flight() || self.completion_pending() {
            return Ok(CpuVisibilityAdmission::Busy);
        }
        let scope = if experiment {
            Scope::CpuRanges(self.cpu_access_ranges(access)?)
        } else {
            Scope::CpuPrefix
        };
        Ok(CpuVisibilityAdmission::Work(
            self.loan_visibility_work(scope)?,
        ))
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
        let epoch = ReplayEpoch(
            self.asynchronous
                .next_replay_epoch
                .checked_add(1)
                .ok_or(Error::Argument)?,
        );
        if self.renderer.is_none() {
            return Err(Error::Unsupported(
                "CPU visibility has no renderer owner".into(),
            ));
        }
        if !self.begin_pending_writes(epoch, &[])? {
            return Err(Error::Argument);
        }
        let mut runtime = self.replay_facade();
        runtime.canonical_completion = true;
        runtime.renderer = self.renderer.take();
        self.asynchronous.next_replay_epoch = epoch.0;
        self.asynchronous.in_flight = Some(epoch);
        Ok(VisibilityWork {
            runtime,
            epoch,
            scope,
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
            "nvnMemoryPoolMapVirtual" if self.experiment_c_texture_fence_policy() => {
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
                if self.experiment_c_texture_fence_policy() {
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
                let size = texture_layout::layout(&texture.desc)
                    .map_err(|e| Error::Unsupported(format!("texture visibility layout: {e:?}")))?
                    .size;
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
        self.finish_recording_writes(work.epoch)?;
        self.complete_pending_writes_through(work.epoch)?;
        self.asynchronous.completed_replay_epoch =
            self.asynchronous.completed_replay_epoch.max(work.epoch.0);
        Ok(())
    }
}
