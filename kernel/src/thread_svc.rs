//! Thread priority, core mask, id, and preemption-synchronize SVCs.

use crate::handle::Handle;
use crate::id::{AffinityMask, KernelError, KernelResult, Priority, ThreadId};
use crate::phase::Finish;
use crate::step::Exec;
use crate::svc::{Registers, SvcHandled};

impl crate::Kernel {
    pub(crate) fn svc_thread(
        &mut self,
        id: ThreadId,
        imm: u32,
        regs: &mut Registers,
    ) -> Result<Exec, KernelError> {
        match imm {
            0x0C => self.get_priority(regs),
            0x0D => self.set_priority(regs),
            0x0E => self.get_mask(regs),
            0x0F => self.set_mask(id, regs),
            0x10 => self.current_core(id, regs),
            0x25 => self.get_thread_id(regs),
            _ => self.sync_preemption(id, regs),
        }
    }

    fn get_priority(&self, regs: &mut Registers) -> Result<Exec, KernelError> {
        match self.thread_id(Handle::from_raw(regs.x[1] as u32)) {
            Some(id) => {
                regs.x[0] = 0;
                regs.x[1] = u64::from(self.thread(id)?.priority.raw());
            }
            None => regs.x[0] = u64::from(KernelResult::BadHandle.code()),
        }
        Ok(Exec::Done(SvcHandled::Kernel))
    }

    fn set_priority(&mut self, regs: &mut Registers) -> Result<Exec, KernelError> {
        let priority = regs.x[1] as u32;
        if !(28..=59).contains(&priority) {
            regs.x[0] = u64::from(KernelResult::BadState.code());
            return Ok(Exec::Done(SvcHandled::Kernel));
        }
        let Some(id) = self.thread_id(Handle::from_raw(regs.x[0] as u32)) else {
            regs.x[0] = u64::from(KernelResult::BadHandle.code());
            return Ok(Exec::Done(SvcHandled::Kernel));
        };
        if let Some(priority) = Priority::new(priority as u8) {
            self.thread_mut(id)?.priority = priority;
            self.core_kick()?;
        }
        regs.x[0] = 0;
        Ok(Exec::Done(SvcHandled::Kernel))
    }

    fn get_mask(&self, regs: &mut Registers) -> Result<Exec, KernelError> {
        let Some(id) = self.thread_id(Handle::from_raw(regs.x[2] as u32)) else {
            regs.x[0] = u64::from(KernelResult::BadHandle.code());
            return Ok(Exec::Done(SvcHandled::Kernel));
        };
        let thread = self.thread(id)?;
        regs.x[0] = 0;
        regs.x[1] = thread.ideal_core as u32 as u64;
        regs.x[2] = thread.affinity.bits();
        Ok(Exec::Done(SvcHandled::Kernel))
    }

    fn set_mask(&mut self, caller: ThreadId, regs: &mut Registers) -> Result<Exec, KernelError> {
        let Some(id) = self.thread_id(Handle::from_raw(regs.x[0] as u32)) else {
            regs.x[0] = u64::from(KernelResult::BadHandle.code());
            return Ok(Exec::Done(SvcHandled::Kernel));
        };
        let ideal = regs.x[1] as u32 as i32;
        let before = self.thread(id)?.affinity;
        {
            let thread = self.thread_mut(id)?;
            if ideal >= 0 {
                thread.ideal_core = ideal;
            } else if ideal == -1 {
                thread.ideal_core = 0;
            }
            if regs.x[2] != 0 {
                thread.affinity = AffinityMask::new(regs.x[2]);
            }
        }
        self.cores.reindex(id, before, self.thread(id)?.affinity);
        let migrate = {
            let thread = self.thread(id)?;
            id == caller
                && thread
                    .current_core
                    .is_some_and(|core| !thread.affinity.allows(core))
        };
        if migrate {
            self.core_put(id)?;
            if !self.core_take(id)? {
                self.park_result(id, 0)?;
                return Ok(Exec::Parked);
            }
        }
        self.core_kick()?;
        regs.x[0] = 0;
        Ok(Exec::Done(SvcHandled::Kernel))
    }

    fn current_core(&self, id: ThreadId, regs: &mut Registers) -> Result<Exec, KernelError> {
        let thread = self.thread(id)?;
        regs.x[0] = match thread.current_core {
            Some(core) => u64::from(core.index()),
            None => thread.ideal_core as u32 as u64,
        };
        Ok(Exec::Done(SvcHandled::Kernel))
    }

    fn get_thread_id(&self, regs: &mut Registers) -> Result<Exec, KernelError> {
        match self.thread_id(Handle::from_raw(regs.x[1] as u32)) {
            Some(id) => {
                regs.x[0] = 0;
                regs.x[1] = self.thread(id)?.id.raw();
            }
            None => regs.x[0] = u64::from(KernelResult::BadHandle.code()),
        }
        Ok(Exec::Done(SvcHandled::Kernel))
    }

    fn sync_preemption(&mut self, id: ThreadId, regs: &mut Registers) -> Result<Exec, KernelError> {
        if !self.ap_sync(id)? {
            self.thread_mut(id)?.after = crate::phase::After::Finish(Finish::x0(0));
            return Ok(Exec::Parked);
        }
        regs.x[0] = 0;
        Ok(Exec::Done(SvcHandled::Kernel))
    }
}
