//! SVC entry. The checkpoint runs before the body. A parked caller resumes in `settle`.

use crate::id::{Fault, KernelError, ThreadId};
use crate::phase::{After, Phase};
use crate::svc::{Registers, SvcHandled};

impl crate::Kernel {
    pub fn call_svc(
        &mut self,
        caller: ThreadId,
        imm: u32,
        regs: &mut Registers,
    ) -> Result<SvcStep, KernelError> {
        if let Some(code) = self.process_exit {
            return Ok(SvcStep::Stopped(Stop::Process(code)));
        }
        self.revoke_native_return(caller);
        if self.thread(caller)?.ready.is_some() {
            return Err(KernelError::Fatal(Fault::Pending));
        }
        if self.thread(caller)?.phase != Phase::Running {
            return Err(KernelError::Fatal(Fault::NotRunning));
        }
        let previous = self.acting;
        self.acting = Some(caller);
        self.thread_mut(caller)?.inflight = Some(*regs);
        self.checkpoint(caller)?;
        let parked = self.thread(caller)?.phase != Phase::Running;
        let exec = if parked {
            self.thread_mut(caller)?.after = After::Deferred { imm, regs: *regs };
            Exec::Parked
        } else {
            self.exec(caller, imm, regs)?
        };
        self.settle()?;
        self.acting = previous;
        self.finish_call(caller, exec, regs)
    }

    pub(crate) fn exec(
        &mut self,
        id: ThreadId,
        imm: u32,
        regs: &mut Registers,
    ) -> Result<Exec, KernelError> {
        self.enter_body(id);
        let result = self.dispatch(id, imm, regs)?;
        if !matches!(result, Exec::Parked) {
            self.leave_body(id);
        }
        Ok(result)
    }

    fn dispatch(
        &mut self,
        id: ThreadId,
        imm: u32,
        regs: &mut Registers,
    ) -> Result<Exec, KernelError> {
        match imm {
            0x08 | 0x09 | 0x0A | 0x0B => self.svc_life(id, imm, regs),
            0x0C | 0x0D | 0x0E | 0x0F | 0x10 | 0x25 | 0x36 => self.svc_thread(id, imm, regs),
            0x1A | 0x1B | 0x1C | 0x1D => self.svc_mutex(id, imm, regs),
            0x34 | 0x35 => self.svc_address(id, imm, regs),
            0x11 | 0x12 | 0x17 | 0x45 => self.svc_event(imm, regs),
            0x18 | 0x19 => self.svc_wait(id, imm, regs),
            0x16 => self.svc_close(regs),
            _ => self.svc_host(id, imm, regs),
        }
    }

    fn enter_body(&mut self, id: ThreadId) {
        let Some(thread) = self.threads.get_mut(id) else {
            return;
        };
        if thread.in_svc {
            return;
        }
        thread.prefix.host_depth += 1;
        thread.in_svc = true;
    }

    fn leave_body(&mut self, id: ThreadId) {
        let Some(thread) = self.threads.get_mut(id) else {
            return;
        };
        if !thread.in_svc {
            return;
        }
        thread.prefix.host_depth -= 1;
        thread.in_svc = false;
        if thread.prefix.host_depth == 0 && thread.prefix.preempt != 0 {
            let waiters: Vec<_> = self
                .cores
                .wait
                .iter()
                .copied()
                .filter(|waiter| {
                    self.threads
                        .get(*waiter)
                        .is_some_and(|t| t.target == Some(id))
                })
                .collect();
            for waiter in waiters {
                self.native_wake(waiter);
            }
        }
    }
}

// Results of one supervisor call after the scheduler lock is released.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    Thread,
    Process(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SvcStep {
    Returned(SvcHandled),
    Parked,
    Stopped(Stop),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Exec {
    Done(SvcHandled),
    Parked,
    Stop(Stop),
}
