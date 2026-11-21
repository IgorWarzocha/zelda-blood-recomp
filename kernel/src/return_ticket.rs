//! Single-consumer result for one parked native SVC. The scheduler keeps the
//! right to withdraw an unconsumed result before changing core ownership.
use crate::phase::{Phase, Ready};
use crate::{Kernel, PreemptMode, Registers, SvcHandled, ThreadId};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, Default)]
pub struct NativeReturn(Arc<Mutex<Option<Ready>>>);

impl NativeReturn {
    fn take(&self) -> Option<Ready> {
        self.0.lock().expect("native return slot poisoned").take()
    }

    pub fn consume(&self) -> Option<(SvcHandled, Registers)> {
        self.take().map(|ready| (ready.handled, ready.regs))
    }
}

impl Kernel {
    pub fn arm_native_return(&mut self, id: ThreadId) -> Option<NativeReturn> {
        if self.cores.preempt != Some(PreemptMode::InheritOnly) {
            return None;
        }
        let thread = self.threads.get_mut(id)?;
        thread.native_return_armed = true;
        Some(
            thread
                .native_return
                .get_or_insert_with(Default::default)
                .clone(),
        )
    }

    /// Called at the publication boundary, after continuations and queued
    /// events have run under the kernel guard, before notifying the native owner.
    pub fn publish_native_returns(&mut self, wakes: &[ThreadId]) {
        if self.process_exit.is_some() {
            return;
        }
        for &id in wakes {
            let Some(thread) = self.threads.get_mut(id) else {
                continue;
            };
            if !thread.native_return_armed
                || thread.phase != Phase::Running
                || thread.current_core.is_none()
                || thread.prefix.preempt != 0
                || !thread
                    .ready
                    .as_ref()
                    .is_some_and(|r| matches!(r.handled, SvcHandled::Kernel))
            {
                continue;
            }
            if let Some(ticket) = &thread.native_return {
                *ticket.0.lock().expect("native return slot poisoned") = thread.ready.take();
                self.confirm_native_owner(id);
            }
        }
    }

    pub(crate) fn revoke_native_return(&mut self, id: ThreadId) {
        if let Some(thread) = self.threads.get_mut(id)
            && std::mem::take(&mut thread.native_return_armed)
            && let Some(ticket) = &thread.native_return
            && let Some(ready) = ticket.take()
        {
            debug_assert!(thread.ready.is_none());
            thread.ready = Some(ready);
        }
    }

    pub(crate) fn stop_native_returns(&mut self, code: u32) {
        for thread in &mut self.threads.threads {
            thread.native_return_armed = false;
            if let Some(ticket) = thread.native_return.take() {
                ticket.take();
            }
        }
        self.process_exit = Some(code);
    }
}
