//! Bounded renderer loans retain each job's packet, epoch and physical receipt.
use super::*;
use crate::native::DeviceSession;
use crate::native::{ReplayProgress, replay::SubmittedReplayParts};
mod admission;
mod commit;
mod continuation;
mod execute;
mod writes;
pub(super) use writes::ReplayWrites;

const MAX_JOBS: usize = 4;
const MAX_RETAINED_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReplayEpoch(pub(in crate::native) u64);

struct ReplayJob {
    queue: u64,
    admission: Option<WriteAdmission>,
    job: Job,
}

#[derive(Clone, Copy)]
struct WriteAdmission {
    epoch: ReplayEpoch,
    plan: &'static str,
    ranges: usize,
    ledger: &'static str,
}

#[must_use = "execute and commit the owned renderer loan"]
pub struct ReplayWork {
    runtime: DeviceSession,
    first_epoch: ReplayEpoch,
    jobs: Vec<ReplayJob>,
    selection_end: &'static str,
    continuations_left: u8,
}

struct Finished {
    progress: ReplayProgress,
    parts: SubmittedReplayParts,
    presentation: Option<crate::native::present::Pending>,
    gpu_feed_cut: bool,
}

#[must_use = "return the renderer and retain submitted ownership"]
pub struct ReplayCompletion {
    work: Box<ReplayWork>,
    result: Result<Vec<Finished>, Error>,
}

impl DeviceSession {
    pub fn replay_in_flight(&self) -> bool {
        self.loan_epoch.is_some()
    }
}
impl Runtime {
    /// Frontend admission also waits for the named renderer owner to return.
    /// A deferred visibility follow-up can borrow an already-published epoch.
    pub fn replay_epoch_done(&self, epoch: ReplayEpoch) -> bool {
        self.replay_publication_done(epoch) && self.loan_epoch != Some(epoch)
    }

    pub(super) fn replay_publication_done(&self, epoch: ReplayEpoch) -> bool {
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
        let needs_renderer = Self::needs_renderer_barrier(name) || unguarded_invalidate;
        if needs_renderer {
            if let Some(owner) = self.loan_epoch {
                // Publication can precede deferred texture/PTE retirement. The
                // frontend still needs the executor held by that real owner.
                if self.replay_publication_done(latest) {
                    static NOTICE: std::sync::Once = std::sync::Once::new();
                    NOTICE.call_once(|| eprintln!(
                        "nvn: frontend renderer admission waits for published-epoch owner name={name} owner_epoch={} latest_epoch={} completed_epoch={}; real loan must return before the API is invoked",
                        owner.0, latest.0, self.asynchronous.completed_replay_epoch
                    ));
                }
                return Ok(Some(owner));
            }
        }
        Ok((needs_renderer && !self.replay_publication_done(latest)).then_some(latest))
    }
}
