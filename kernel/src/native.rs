//! Cooperative checkpoints for native guest continuations.

use crate::{Kernel, KernelError, Phase, ThreadId};

impl Kernel {
    /// Drain after the scheduler operation, then notify these continuations
    /// only after releasing the kernel lock. A wake is not an SVC result.
    pub fn take_native_wakes(&mut self) -> Vec<ThreadId> {
        std::mem::take(&mut self.native_wakes)
    }

    pub(crate) fn native_wake(&mut self, id: ThreadId) {
        if !self.native_wakes.contains(&id) {
            self.native_wakes.push(id);
        }
    }

    /// This continuation's absolute deadline, never another thread's timeout.
    /// Native host code uses the same epoch.
    /// Core waiters retain the existing bounded preemption retry; this does not
    /// add signal-based interruption of live native guest continuations.
    pub fn next_wake_ns(&self, id: ThreadId) -> Option<u64> {
        let thread = self.threads.get(id)?;
        match thread.phase {
            Phase::Sleeping => return Some(thread.sleep_until),
            Phase::Blocked => return thread.deadline,
            Phase::CoreWait => {}
            _ => return None,
        }
        if self.cores.preempt != Some(crate::PreemptMode::Interrupt) {
            return None;
        }
        let owner = self.threads.get(thread.target?)?;
        if owner.current_core.is_none()
            || owner.prefix.preempt == 0
            || owner.prefix.host_depth > 0
        {
            return None;
        }
        let first = thread.waited_since
            .saturating_add(crate::core::PREEMPT_FIRST_WAIT_NS);
        Some(if first > self.now_ns {
            first
        } else {
            self.now_ns.saturating_add(crate::core::PREEMPT_RETRY_GAP_NS)
        })
    }

    /// Yield a preempted core without consuming a parked SVC's return registers.
    pub fn native_checkpoint(&mut self, id: ThreadId) -> Result<bool, KernelError> {
        self.checkpoint(id)?;
        self.confirm_native_owner(id);
        if self.thread(id)?.phase == Phase::Running {
            return Ok(true);
        }
        self.settle()?;
        Ok(self.thread(id)?.phase == Phase::Running)
    }

    pub fn process_exit_code(&self) -> Option<u32> {
        self.process_exit
    }
}
