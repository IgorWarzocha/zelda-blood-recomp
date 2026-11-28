//! Thread priority, core mask, id, and preemption-synchronize SVCs.

use crate::core::{CoreMaskUpdate, IdealCoreArg};
use crate::entry::Exec;
use crate::handle::Handle;
use crate::id::{AffinityMask, CoreId, Fault, KernelError, KernelResult, Priority, ThreadId};
use crate::phase::Finish;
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
        let update = CoreMaskUpdate::from_guest(regs.x[1] as u32 as i32, regs.x[2]);
        let before = self.thread(id)?.affinity;
        {
            let thread = self.thread_mut(id)?;
            match update.ideal {
                IdealCoreArg::Index(core) => thread.ideal_core = core as i32,
                IdealCoreArg::ProcessDefault => thread.ideal_core = i32::from(CoreId::MAIN.index()),
                IdealCoreArg::ProcessIdeal => {
                    thread.ideal_core = i32::from(CoreId::MAIN.index());
                    thread.affinity = AffinityMask::single(CoreId::MAIN);
                }
                IdealCoreArg::Keep => {}
            }
            if !matches!(update.ideal, IdealCoreArg::ProcessIdeal) && update.affinity != 0 {
                thread.affinity = AffinityMask::new(update.affinity);
            }
        }
        self.cores.reindex(id, before, self.thread(id)?.affinity);
        let off_core = {
            let thread = self.thread(id)?;
            thread
                .current_core
                .is_some_and(|core| !thread.affinity.allows(core))
        };
        // The caller is in this SVC and moves immediately. Any other owner,
        // whether the mask came from `-2` or an explicit value, yields at its
        // own checkpoint. That handoff does not replace `prefix.preempt`.
        if off_core && id == caller {
            self.thread_mut(id)?.affinity_handoff = false;
            self.core_put(id)?;
            if !self.core_take(id)? {
                self.park_result(id, 0)?;
                return Ok(Exec::Parked);
            }
        } else if off_core {
            self.revoke_native_owner(id);
            self.revoke_native_return(id);
            self.thread_mut(id)?.affinity_handoff = true;
            self.native_wake(id);
        } else if self.thread(id)?.affinity_handoff {
            self.thread_mut(id)?.affinity_handoff = false;
        }
        self.core_kick()?;
        regs.x[0] = 0;
        Ok(Exec::Done(SvcHandled::Kernel))
    }

    fn current_core(&self, id: ThreadId, regs: &mut Registers) -> Result<Exec, KernelError> {
        let core = self
            .thread(id)?
            .current_core
            .ok_or(KernelError::Fatal(Fault::NotRunning))?;
        regs.x[0] = u64::from(core.index());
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
