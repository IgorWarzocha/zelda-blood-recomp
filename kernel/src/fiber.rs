//! Guest fibers. A fiber may resume on another thread. The host keeps the full `Cpu`.
//!
//! Switching copies `tpidr`, `tpidrro`, `fpcr`, and `fpsr`. A new fiber's stack starts
//! at the top of its guest stack. The host clears the exclusive monitor.

use crate::id::{Fault, FiberId, KernelError};
use crate::thread::GuestThread;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FiberRegs {
    pub sp: u64,
    pub tpidr: u64,
    pub tpidrro: u64,
    pub fpcr: u64,
    pub fpsr: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FiberState {
    New,
    Started,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fiber {
    pub id: FiberId,
    pub addr: u64,
    pub func: u64,
    pub arg: u64,
    pub stack: u64,
    pub size: u64,
    pub state: FiberState,
    pub running: bool,
    pub ctx: FiberRegs,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FiberInit {
    pub addr: u64,
    pub func: u64,
    pub arg: u64,
    pub stack: u64,
    pub size: u64,
    pub flags: u32,
}

#[derive(Clone, Debug)]
pub struct FiberTable {
    pub fibers: Vec<Fiber>,
    next: u64,
}

impl FiberTable {
    pub const CAP: usize = 1024;

    pub fn new() -> Self {
        Self {
            fibers: Vec::new(),
            next: 1,
        }
    }

    pub fn initialize(&mut self, init: FiberInit) -> Result<FiberId, KernelError> {
        let _ = init.flags;
        if let Some(fiber) = self.fibers.iter_mut().find(|fiber| fiber.addr == init.addr) {
            if fiber.running {
                return Err(KernelError::Fatal(Fault::FiberRunning));
            }
            fiber.func = init.func;
            fiber.arg = init.arg;
            fiber.stack = init.stack;
            fiber.size = init.size;
            fiber.state = FiberState::New;
            fiber.running = false;
            fiber.ctx = FiberRegs::default();
            return Ok(fiber.id);
        }
        if self.fibers.len() >= Self::CAP {
            return Err(KernelError::Fatal(Fault::FiberLimit));
        }
        let id = FiberId::from_raw(self.next);
        self.next += 1;
        self.fibers.push(Fiber {
            id,
            addr: init.addr,
            func: init.func,
            arg: init.arg,
            stack: init.stack,
            size: init.size,
            state: FiberState::New,
            running: false,
            ctx: FiberRegs::default(),
        });
        Ok(id)
    }

    pub fn finalize(&mut self, addr: u64) -> Result<(), KernelError> {
        let index = self
            .fibers
            .iter()
            .position(|fiber| fiber.addr == addr)
            .ok_or(KernelError::Fatal(Fault::FiberMissing))?;
        if self.fibers[index].running {
            return Err(KernelError::Fatal(Fault::FiberRunning));
        }
        self.fibers.remove(index);
        Ok(())
    }

    fn by_id_mut(&mut self, id: FiberId) -> Option<&mut Fiber> {
        self.fibers.iter_mut().find(|fiber| fiber.id == id)
    }

    pub fn current_addr(&self, thread: &GuestThread) -> u64 {
        thread
            .fiber
            .and_then(|id| self.fibers.iter().find(|fiber| fiber.id == id))
            .map(|fiber| fiber.addr)
            .unwrap_or(0)
    }
}

impl Default for FiberTable {
    fn default() -> Self {
        Self::new()
    }
}

impl crate::Kernel {
    pub fn initialize_fiber(&mut self, init: FiberInit) -> Result<FiberId, KernelError> {
        self.fibers.initialize(init)
    }

    pub fn finalize_fiber(&mut self, addr: u64) -> Result<(), KernelError> {
        self.fibers.finalize(addr)
    }

    pub fn current_fiber(&self, id: crate::id::ThreadId) -> Result<u64, KernelError> {
        Ok(self.fibers.current_addr(self.thread(id)?))
    }

    pub fn switch_fiber(
        &mut self,
        id: crate::id::ThreadId,
        addr: u64,
        from: FiberRegs,
    ) -> Result<FiberRegs, KernelError> {
        let outcome = {
            let thread = self
                .threads
                .get_mut(id)
                .ok_or(KernelError::Fatal(Fault::NoGuestThread))?;
            switch(&mut self.fibers, thread, addr, from)?
        };
        if outcome.exit_now {
            self.thread_finish(id)?;
        }
        Ok(outcome.regs)
    }
}

struct SwitchOut {
    regs: FiberRegs,
    exit_now: bool,
}

fn switch(
    fibers: &mut FiberTable,
    thread: &mut GuestThread,
    addr: u64,
    from: FiberRegs,
) -> Result<SwitchOut, KernelError> {
    if let Some(id) = thread.fiber {
        let fiber = fibers
            .by_id_mut(id)
            .ok_or(KernelError::Fatal(Fault::FiberMissing))?;
        fiber.ctx = from;
    } else {
        thread.ctx = from;
    }
    if addr == 0 {
        let leaving = thread
            .fiber
            .take()
            .ok_or(KernelError::Fatal(Fault::FiberMissing))?;
        if let Some(fiber) = fibers.by_id_mut(leaving) {
            fiber.running = false;
        }
        thread.ctx.tpidr = from.tpidr;
        thread.ctx.tpidrro = from.tpidrro;
        thread.ctx.fpcr = from.fpcr;
        thread.ctx.fpsr = from.fpsr;
        let exit_now = thread.exit_pending;
        thread.exit_pending = false;
        return Ok(SwitchOut {
            regs: thread.ctx,
            exit_now,
        });
    }
    if thread.fiber.is_some_and(|id| {
        fibers
            .fibers
            .iter()
            .any(|fiber| fiber.id == id && fiber.addr == addr)
    }) {
        return Ok(SwitchOut {
            regs: from,
            exit_now: false,
        });
    }
    let (regs, dest_id) = {
        let dest = fibers
            .fibers
            .iter_mut()
            .find(|fiber| fiber.addr == addr)
            .ok_or(KernelError::Fatal(Fault::FiberMissing))?;
        if dest.state == FiberState::Done {
            return Err(KernelError::Fatal(Fault::FiberFinished));
        }
        if dest.running {
            return Err(KernelError::Fatal(Fault::FiberRunning));
        }
        dest.running = true;
        if dest.state == FiberState::New {
            dest.ctx.sp = dest.stack.wrapping_add(dest.size) & !15;
            dest.state = FiberState::Started;
        }
        dest.ctx.tpidr = from.tpidr;
        dest.ctx.tpidrro = from.tpidrro;
        dest.ctx.fpcr = from.fpcr;
        dest.ctx.fpsr = from.fpsr;
        (dest.ctx, dest.id)
    };
    let leaving = thread.fiber.replace(dest_id);
    if let Some(id) = leaving {
        if let Some(fiber) = fibers.by_id_mut(id) {
            fiber.running = false;
        }
    }
    Ok(SwitchOut {
        regs,
        exit_now: false,
    })
}
