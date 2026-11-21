//! Giving a virtual core up around a blocking host call, and spin-loop handoff.
//!
//! `core_away` matches `kern_core_away`: a thread with no core, including an ungated
//! thread, stays put. Spin handoff uses the kernel's configured threshold on one
//! loop head, independently of preemption retry timing.

use crate::id::KernelError;
use crate::id::ThreadId;
use crate::phase::Phase;
use crate::thread::SchedState;

const SPIN_GAP_NS: u64 = 20_000;

impl crate::Kernel {
    /// A synchronous host computation is not a guest wait. It may lend its
    /// core only once guest inputs have been captured, and never while the
    /// guest is inside a preemption-disabled per-core critical section.
    pub fn host_work_away(&mut self, id: ThreadId) -> Result<bool, KernelError> {
        let thread = self.thread(id)?;
        if thread.current_core.is_none()
            || thread.phase != Phase::Running
            || self.preemption_disabled(id)?
        {
            return Ok(false);
        }
        self.core_away(id)
    }

    pub fn core_away(&mut self, id: ThreadId) -> Result<bool, KernelError> {
        if self.thread(id)?.current_core.is_none() {
            return Ok(false);
        }
        self.core_put(id)?;
        let thread = self.thread_mut(id)?;
        thread.phase = Phase::HostAway;
        thread.sched = SchedState::Host;
        self.progress.remove(id);
        Ok(true)
    }

    pub fn core_back(&mut self, id: ThreadId) -> Result<(), KernelError> {
        if self.thread(id)?.phase != Phase::HostAway {
            return Ok(());
        }
        self.thread_mut(id)?.phase = Phase::NeedsCore;
        self.refresh_progress(id);
        let _ = self.core_take(id)?;
        self.settle()
    }

    /// One pass of a guest spin loop. Hands the core to any waiter after the threshold.
    pub fn spin_gate(&mut self, id: ThreadId, head: u64) -> Result<(), KernelError> {
        let now = self.now_ns;
        let (previous, last, started, core) = {
            let thread = self.thread(id)?;
            (
                thread.sw_head,
                thread.sw_last,
                thread.sw_t0,
                thread.current_core,
            )
        };
        let fresh = head != previous || now.saturating_sub(last) > SPIN_GAP_NS;
        {
            let thread = self.thread_mut(id)?;
            if fresh {
                thread.sw_head = head;
                thread.sw_t0 = now;
            }
            thread.sw_last = now;
        }
        let started = if fresh { now } else { started };
        if !self.spin_on || core.is_none() || now.saturating_sub(started) < self.spin_handoff_ns {
            return Ok(());
        }
        if self.cores.wait.is_empty() {
            return Ok(());
        }
        if self.core_away(id)? {
            self.core_back(id)?;
        }
        let now_ns = self.now_ns;
        if let Ok(thread) = self.thread_mut(id) {
            thread.sw_last = now_ns;
        }
        Ok(())
    }
}
