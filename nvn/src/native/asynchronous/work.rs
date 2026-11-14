//! Bounded renderer loans retain each job's packet, epoch and physical receipt.
use super::*;
use crate::native::{ReplayProgress, replay::SubmittedReplayParts};
mod admission;
mod commit;
mod execute;

const MAX_JOBS: usize = 4;
const MAX_RETAINED_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReplayEpoch(pub(in crate::native) u64);

struct ReplayJob {
    queue: u64,
    epoch: Option<ReplayEpoch>,
    job: Job,
    intervals: Vec<(u64, u64)>,
}

#[must_use = "execute and commit the owned renderer loan"]
pub struct ReplayWork {
    runtime: Runtime,
    first_epoch: ReplayEpoch,
    jobs: Vec<ReplayJob>,
}

struct Finished {
    progress: ReplayProgress,
    parts: SubmittedReplayParts,
    presentation: Option<crate::native::present::Pending>,
}

#[must_use = "return the renderer and retain submitted ownership"]
pub struct ReplayCompletion {
    work: ReplayWork,
    result: Result<Vec<Finished>, Error>,
}

impl Runtime {
    pub fn replay_in_flight(&self) -> bool {
        self.asynchronous.in_flight.is_some()
    }

    pub fn replay_epoch_done(&self, epoch: ReplayEpoch) -> bool {
        self.asynchronous.completed_replay_epoch >= epoch.0
    }

    pub fn needs_renderer_barrier(name: &str) -> bool {
        // Guarded mapped access has its own CpuAccess admission. Invalidate
        // need not drain unrelated recording; unguarded hosts are handled below.
        matches!(
            name,
            "nvnMemoryPoolInitialize"
                | "nvnMemoryPoolFinalize"
                | "nvnMemoryPoolMapVirtual"
                | "nvnQueueInitialize"
                | "nvnQueueFinalize"
                | "nvnQueueFinish"
                | "nvnDeviceFinalize"
                | "nvnWindowFinalize"
                | "nvnTextureInitialize"
                | "nvnTextureReadTexels"
                | "nvnTextureReadTexelsStrided"
                | "nvnTextureWriteTexels"
                | "nvnTextureWriteTexelsStrided"
                | "nvnTextureFlushTexels"
                | "nvnTextureInvalidateTexels"
        )
    }

    pub fn frontend_replay_barrier(
        &self,
        name: &str,
        cpu: &cpu::Cpu,
    ) -> Result<Option<ReplayEpoch>, Error> {
        if name == "nvnMemoryPoolInitialize"
            && self.native_gpu_guard_active()
            && matches!(self.pool_info(cpu.x[0]), Err(Error::Object(_)))
        {
            return Ok(None);
        }
        if name == "nvnTextureInitialize" {
            let pointer = cpu.x[1].checked_add(80).ok_or(Error::Argument)?;
            let packaged = u64::from_le_bytes(self.read(pointer, 8)?.try_into().unwrap());
            if packaged == 0 {
                return Ok(None);
            }
        }
        let unguarded_invalidate = matches!(
            name,
            "nvnMemoryPoolInvalidateMappedRange" | "nvnBufferInvalidateMappedRange"
        ) && !self.native_gpu_guard_active();
        if unguarded_invalidate {
            // Without native access interception, later guest loads cannot
            // request publication themselves. Keep their visibility boundary.
            static FALLBACK: std::sync::Once = std::sync::Once::new();
            FALLBACK.call_once(|| eprintln!("nvn: mapped invalidate retains renderer visibility barrier: native CPU access guarding unavailable"));
        }
        let latest = self.latest_replay_epoch()?;
        Ok(
            ((Self::needs_renderer_barrier(name) || unguarded_invalidate)
                && latest.0 > self.asynchronous.completed_replay_epoch)
                .then_some(latest),
        )
    }
}
