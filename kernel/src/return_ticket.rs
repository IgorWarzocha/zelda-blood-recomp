//! Single-consumer result for one parked native SVC. The scheduler keeps the
//! right to withdraw an unconsumed result before changing core ownership.
use crate::phase::{Phase, Ready};
use crate::{Kernel, Registers, SvcHandled, ThreadId};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone, Debug, Default)]
pub struct NativeReturn(Arc<Slot>);

#[derive(Debug, Default)]
struct Slot {
    ready: Mutex<Option<Ready>>,
    waiting_for_core: AtomicBool,
}

impl Slot {
    // Only the kernel guard writes this hint. The consumer samples Wake
    // before reading it, so a racing grant cannot leave it parked.
    fn set_core_wait(&self, pending: bool) {
        if self.waiting_for_core.load(Ordering::Relaxed) != pending {
            self.waiting_for_core.store(pending, Ordering::Release);
        }
    }

    fn take_ready(&self) -> Option<Ready> {
        self.ready
            .lock()
            .expect("native return slot poisoned")
            .take()
    }
}

pub enum NativeReturnState {
    Ready(SvcHandled),
    CoreWait,
    Poll,
}

impl NativeReturn {
    pub fn observe(&self, regs: &mut Registers) -> NativeReturnState {
        if self.0.waiting_for_core.load(Ordering::Acquire) {
            NativeReturnState::CoreWait
        } else if let Some(ready) = self.0.take_ready() {
            *regs = ready.regs;
            NativeReturnState::Ready(ready.handled)
        } else {
            NativeReturnState::Poll
        }
    }
}

impl Kernel {
    pub fn arm_native_return(&mut self, id: ThreadId) -> Option<NativeReturn> {
        let thread = self.threads.get_mut(id)?;
        thread.native_return_armed = true;
        let waiting_for_core = thread.phase == Phase::CoreWait && thread.current_core.is_none();
        let ticket = thread.native_return.get_or_insert_with(Default::default);
        ticket.0.set_core_wait(waiting_for_core);
        Some(ticket.clone())
    }

    /// Called at the publication boundary, after continuations and queued
    /// events have run under the kernel guard, before notifying the native owner.
    pub fn publish_native_returns(&mut self, wakes: &[ThreadId], healthy: bool) {
        if self.process_exit.is_some() {
            return;
        }
        for &id in wakes {
            let Some(thread) = self.threads.get_mut(id) else {
                continue;
            };
            if !thread.native_return_armed {
                continue;
            }
            if let Some(ticket) = &thread.native_return {
                // An ungranted virtual core is producer-owned. Re-polling
                // after a wake about its target cannot advance this caller.
                // core_grant publishes a new state before sending its Wake.
                ticket.0.set_core_wait(
                    healthy && thread.phase == Phase::CoreWait && thread.current_core.is_none(),
                );
                if healthy
                    && thread.phase == Phase::Running
                    && thread.current_core.is_some()
                    && thread.prefix.preempt == 0
                    && thread
                        .ready
                        .as_ref()
                        .is_some_and(|r| matches!(r.handled, SvcHandled::Kernel))
                {
                    *ticket.0.ready.lock().expect("native return slot poisoned") =
                        thread.ready.take();
                    self.confirm_native_owner(id);
                }
            }
        }
    }

    pub(crate) fn revoke_native_return(&mut self, id: ThreadId) {
        if let Some(thread) = self.threads.get_mut(id)
            && std::mem::take(&mut thread.native_return_armed)
            && let Some(ticket) = &thread.native_return
        {
            ticket.0.set_core_wait(false);
            if let Some(ready) = ticket.0.take_ready() {
                debug_assert!(thread.ready.is_none());
                thread.ready = Some(ready);
            }
        }
    }

    pub(crate) fn stop_native_returns(&mut self, code: u32) {
        for thread in &mut self.threads.threads {
            thread.native_return_armed = false;
            if let Some(ticket) = thread.native_return.take() {
                ticket.0.set_core_wait(false);
                ticket.0.take_ready();
            }
        }
        self.process_exit = Some(code);
    }
}
