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
    /// Core waiters rely on wakeups, not timed interruption of the live owner.
    pub fn next_wake_ns(&self, id: ThreadId) -> Option<u64> {
        let thread = self.threads.get(id)?;
        match thread.phase {
            Phase::Sleeping => Some(thread.sleep_until),
            Phase::Blocked => thread.deadline,
            _ => None,
        }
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
