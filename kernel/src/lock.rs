//! Mutex and process-wide condvar SVCs.
//!
//! The condvar key is published before the lock is released. The old-order probe
//! releases first. A signalled waiter takes a free lock or becomes a lock waiter.

use crate::id::WaitKind;
use crate::id::{KernelError, ThreadId, WAITERS_BIT};
use crate::phase::Phase;
use crate::step::Exec;
use crate::svc::{Registers, SvcHandled};
use crate::thread::SchedState;
use crate::wait::WaitStart;

impl crate::Kernel {
    pub(crate) fn svc_mutex(
        &mut self,
        id: ThreadId,
        imm: u32,
        regs: &mut Registers,
    ) -> Result<Exec, KernelError> {
        match imm {
            0x1A => self.arbitrate_lock(id, regs),
            0x1B => self.arbitrate_unlock(regs),
            0x1C => self.wait_key(id, regs),
            0x1D => self.signal_key(regs),
            _ => Ok(Exec::Done(SvcHandled::Kernel)),
        }
    }

    fn arbitrate_lock(&mut self, id: ThreadId, regs: &mut Registers) -> Result<Exec, KernelError> {
        let owner = regs.x[0] as u32;
        let addr = regs.x[1];
        if self.words.read_u32(addr)? != owner | WAITERS_BIT {
            regs.x[0] = 0;
            return Ok(Exec::Done(SvcHandled::Kernel));
        }
        {
            let thread = self.thread_mut(id)?;
            thread.wait.address = addr;
            thread.wait.tag = regs.x[2] as u32;
            thread.wait.object = u64::from(owner);
        }
        self.finish_wait(id, WaitKind::Lock, -1, regs)
    }

    fn arbitrate_unlock(&mut self, regs: &mut Registers) -> Result<Exec, KernelError> {
        self.lock_handoff(regs.x[0])?;
        regs.x[0] = 0;
        Ok(Exec::Done(SvcHandled::Kernel))
    }

    fn wait_key(&mut self, id: ThreadId, regs: &mut Registers) -> Result<Exec, KernelError> {
        let addr = regs.x[0];
        let key = regs.x[1];
        let tag = regs.x[2] as u32;
        let timeout = regs.x[3] as i64;
        if !self.probes.condvar_old_order {
            self.words.write_u32(key, 1)?;
            self.arm_condvar(id, addr, key, tag)?;
            self.lock_handoff(addr)?;
            self.condvar_hook(key)?;
        } else {
            self.lock_handoff(addr)?;
            self.condvar_hook(key)?;
            self.words.write_u32(key, 1)?;
            self.arm_condvar(id, addr, key, tag)?;
        }
        self.thread_mut(id)?.wait.object = key;
        self.finish_wait(id, WaitKind::Condvar, timeout, regs)
    }

    fn signal_key(&mut self, regs: &mut Registers) -> Result<Exec, KernelError> {
        let key = regs.x[0];
        let count = regs.x[1] as i32;
        let mut woken = 0;
        while count <= 0 || woken < count {
            let Some(id) = self.pick(WaitKind::Condvar, key) else {
                break;
            };
            let (addr, tag) = {
                let thread = self.thread(id)?;
                (thread.wait.address, thread.wait.tag)
            };
            self.lock_acquire_for(id, addr, tag)?;
            woken += 1;
        }
        let left = self.threads.threads.iter().any(|thread| {
            thread.phase == Phase::Blocked
                && thread.wait.kind == WaitKind::Condvar
                && thread.wait.key == key
        });
        if !left {
            self.words.write_u32(key, 0)?;
        }
        regs.x[0] = 0;
        Ok(Exec::Done(SvcHandled::Kernel))
    }

    fn arm_condvar(
        &mut self,
        id: ThreadId,
        addr: u64,
        key: u64,
        tag: u32,
    ) -> Result<(), KernelError> {
        let thread = self.thread_mut(id)?;
        thread.wait.key = key;
        thread.wait.address = addr;
        thread.wait.tag = tag;
        Ok(())
    }

    fn condvar_hook(&mut self, key: u64) -> Result<(), KernelError> {
        self.probes.hooked_key = Some(self.words.read_u32(key)?);
        if let Some(hook) = self.probes.condvar_after_release {
            hook();
        }
        Ok(())
    }

    pub(crate) fn lock_handoff(&mut self, addr: u64) -> Result<(), KernelError> {
        let Some(id) = self.pick(WaitKind::Lock, addr) else {
            self.words.write_u32(addr, 0)?;
            return Ok(());
        };
        let more = self.threads.threads.iter().any(|thread| {
            thread.id != id
                && thread.phase == Phase::Blocked
                && thread.wait.kind == WaitKind::Lock
                && thread.wait.address == addr
        });
        let tag = self.thread(id)?.wait.tag;
        self.words
            .write_u32(addr, tag | if more { WAITERS_BIT } else { 0 })?;
        self.wake(id, 0)
    }

    fn lock_acquire_for(&mut self, id: ThreadId, addr: u64, tag: u32) -> Result<(), KernelError> {
        let mut current = self.words.read_u32(addr)?;
        loop {
            if current == 0 {
                if self.words.cas_u32(addr, &mut current, tag)? {
                    return self.wake(id, 0);
                }
                continue;
            }
            let marked = current | WAITERS_BIT;
            if self.words.cas_u32(addr, &mut current, marked)? {
                break;
            }
        }
        let owner = current & !WAITERS_BIT;
        let seq = self.bump_seq();
        let thread = self.thread_mut(id)?;
        thread.sched = SchedState::Lock;
        thread.wait.kind = WaitKind::Lock;
        thread.wait.address = addr;
        thread.wait.tag = tag;
        thread.wait.seq = seq;
        thread.wait.object = u64::from(owner);
        Ok(())
    }

    fn finish_wait(
        &mut self,
        id: ThreadId,
        kind: WaitKind,
        ns: i64,
        regs: &mut Registers,
    ) -> Result<Exec, KernelError> {
        match self.begin_wait(id, kind, ns)? {
            WaitStart::Ready(code) => {
                regs.x[0] = u64::from(code);
                Ok(Exec::Done(SvcHandled::Kernel))
            }
            WaitStart::Parked => Ok(Exec::Parked),
        }
    }
}
