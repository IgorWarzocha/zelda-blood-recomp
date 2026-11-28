//! Resume parked threads after the acting SVC releases the scheduler.
//!
//! That is the single-threaded form of the C kernel lock: a waiter does not run its
//! continuation until the waker's SVC returns or itself waits.

use crate::entry::{Exec, Stop, SvcStep};
use crate::id::{Fault, KernelError, ThreadId};
use crate::phase::{After, Finish, Phase, Ready};
use crate::svc::{Registers, SvcHandled};
use std::collections::BTreeSet;

/// Exact continuations that can advance through the scheduler.
#[derive(Debug, Default)]
pub(crate) struct ProgressQueue(BTreeSet<u64>);

impl ProgressQueue {
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(crate) fn remove(&mut self, id: ThreadId) {
        self.0.remove(&id.raw());
    }

    pub(crate) fn batch(&self) -> Vec<ThreadId> {
        // IDs preserve the dense thread vector's creation order, including
        // after reaping. A batch cannot pull newly eligible work forward.
        self.0.iter().copied().map(ThreadId::from_raw).collect()
    }
}

impl crate::Kernel {
    pub fn poll(&mut self, id: ThreadId, regs: &mut Registers) -> Result<SvcStep, KernelError> {
        let previous = self.acting;
        self.acting = Some(id);
        self.settle()?;
        self.acting = previous;
        self.revoke_native_return(id);
        self.observe(id, regs)
    }

    pub fn advance_to(&mut self, now: u64) -> Result<(), KernelError> {
        if now > self.now_ns {
            self.now_ns = now;
        }
        self.expire_waits()?;
        self.wake_sleeps()?;
        self.settle()
    }

    pub(crate) fn refresh_progress(&mut self, id: ThreadId) {
        let ready = self.threads.get(id).is_some_and(|thread| {
            thread.phase == Phase::NeedsCore
                || (thread.phase == Phase::CoreWait && thread.current_core.is_some())
                || (thread.phase == Phase::Sleeping && thread.sleep_until <= self.now_ns)
        });
        if ready {
            self.progress.0.insert(id.raw());
        } else {
            self.progress.remove(id);
        }
    }

    pub(crate) fn settle(&mut self) -> Result<(), KernelError> {
        for _ in 0..64 {
            let ids = self.progress.batch();
            let mut moved = false;
            for id in ids {
                if self.acting == Some(id) {
                    continue;
                }
                if self.try_progress(id)? {
                    moved = true;
                }
                self.refresh_progress(id);
            }
            if !moved {
                break;
            }
        }
        Ok(())
    }

    fn try_progress(&mut self, id: ThreadId) -> Result<bool, KernelError> {
        let Some(phase) = self.threads.get(id).map(|thread| thread.phase) else {
            return Ok(false);
        };
        let previous = self.acting;
        self.acting = Some(id);
        let moved = match phase {
            Phase::Sleeping => {
                let until = self.thread(id)?.sleep_until;
                if self.now_ns < until {
                    false
                } else {
                    self.thread_mut(id)?.phase = Phase::NeedsCore;
                    self.continue_core(id)?
                }
            }
            Phase::NeedsCore | Phase::CoreWait => self.continue_core(id)?,
            _ => false,
        };
        self.acting = previous;
        Ok(moved)
    }

    fn continue_core(&mut self, id: ThreadId) -> Result<bool, KernelError> {
        let before = self.thread(id)?.phase;
        if !self.core_take(id)? {
            return Ok(self
                .threads
                .get(id)
                .is_some_and(|thread| thread.phase != before));
        }
        self.finish_after(id)?;
        Ok(true)
    }

    fn finish_after(&mut self, id: ThreadId) -> Result<(), KernelError> {
        let after = match self.threads.get_mut(id) {
            Some(thread) => std::mem::replace(&mut thread.after, After::None),
            None => return Ok(()),
        };
        match after {
            After::None => Ok(()),
            After::Finish(finish) => self.deliver_finish(id, finish),
            After::Sync(code) => {
                let mut regs = self.take_inflight(id);
                let exec = self.sync_continue(id, Some(code), &mut regs)?;
                self.store_exec(id, exec, regs)
            }
            After::Deferred { imm, mut regs } => {
                let exec = self.exec(id, imm, &mut regs)?;
                self.store_exec(id, exec, regs)
            }
        }
    }

    fn deliver_finish(&mut self, id: ThreadId, finish: Finish) -> Result<(), KernelError> {
        let mut regs = self.take_inflight(id);
        if let Some(value) = finish.x0 {
            regs.x[0] = value;
        }
        if let Some(value) = finish.x1 {
            regs.x[1] = value;
        }
        if let Some(value) = finish.x2 {
            regs.x[2] = value;
        }
        self.store_exec(id, Exec::Done(SvcHandled::Kernel), regs)
    }

    fn store_exec(&mut self, id: ThreadId, exec: Exec, regs: Registers) -> Result<(), KernelError> {
        match exec {
            Exec::Done(handled) => {
                if self.threads.get(id).is_some() {
                    let thread = self.thread_mut(id)?;
                    thread.inflight = None;
                    thread.ready = Some(Ready { handled, regs });
                }
            }
            Exec::Parked => {
                if self.threads.get(id).is_some() {
                    self.thread_mut(id)?.inflight = Some(regs);
                }
            }
            Exec::Stop(Stop::Process(code)) => self.stop_native_returns(code),
            Exec::Stop(Stop::Thread) => {}
        }
        Ok(())
    }

    pub(crate) fn take_inflight(&mut self, id: ThreadId) -> Registers {
        self.threads
            .get_mut(id)
            .and_then(|thread| thread.inflight.take())
            .unwrap_or_default()
    }

    fn observe(&mut self, id: ThreadId, regs: &mut Registers) -> Result<SvcStep, KernelError> {
        if let Some(code) = self.process_exit {
            return Ok(SvcStep::Stopped(Stop::Process(code)));
        }
        let exited = self
            .threads
            .get(id)
            .map(|thread| thread.phase == Phase::Exited)
            .unwrap_or(true);
        if exited {
            return Ok(SvcStep::Stopped(Stop::Thread));
        }
        if let Some(ready) = self.thread_mut(id)?.ready.take() {
            *regs = ready.regs;
            return Ok(SvcStep::Returned(ready.handled));
        }
        Ok(SvcStep::Parked)
    }
}

impl crate::Kernel {
    pub(crate) fn finish_call(
        &mut self,
        caller: ThreadId,
        exec: Exec,
        regs: &mut Registers,
    ) -> Result<SvcStep, KernelError> {
        if let Exec::Stop(stop) = exec {
            return Ok(SvcStep::Stopped(stop));
        }
        if matches!(exec, Exec::Parked) {
            if self.threads.get(caller).is_none() {
                return Err(KernelError::Fatal(Fault::NoGuestThread));
            }
            if let Some(ready) = self.thread_mut(caller)?.ready.take() {
                *regs = ready.regs;
                return Ok(SvcStep::Returned(ready.handled));
            }
            if self.thread(caller)?.phase == Phase::Exited {
                return Ok(SvcStep::Stopped(Stop::Thread));
            }
            return Ok(SvcStep::Parked);
        }
        let Exec::Done(handled) = exec else {
            return Ok(SvcStep::Parked);
        };
        Ok(SvcStep::Returned(handled))
    }
}
