//! Mutex and process-wide condvar SVCs.
//!
//! The condvar key is published before the lock is released.
//! A signalled waiter takes a free lock or becomes a lock waiter.

use crate::entry::Exec;
use crate::id::WaitKind;
use crate::id::{KernelError, KernelResult, ThreadId, WAITERS_BIT};
use crate::svc::{Registers, SvcHandled};
use crate::thread::SchedState;
use crate::wait::{AddressQueue, WaitStart};
use std::collections::BTreeSet;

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
        self.words.write_u32(key, 1)?;
        self.arm_condvar(id, addr, key, tag)?;
        self.lock_handoff(addr)?;
        self.thread_mut(id)?.wait.object = key;
        self.finish_wait(id, WaitKind::Condvar, timeout, regs)
    }

    fn signal_key(&mut self, regs: &mut Registers) -> Result<Exec, KernelError> {
        let key = regs.x[0];
        let count = regs.x[1] as i32;
        if count == 1 {
            if let Some(id) = self.best_of(self.condvar_waiters.ids(key))? {
                self.signal_condvar_waiter(id)?;
            }
        } else {
            let candidates =
                self.ordered_waiters(self.condvar_waiters.ids(key), self.condvar_waiters.len(key))?;
            let limit = if count <= 0 {
                usize::MAX
            } else {
                count as usize
            };
            for (_, _, id) in candidates.into_iter().take(limit) {
                self.signal_condvar_waiter(id)?;
            }
        }
        if self.condvar_waiters.len(key) == 0 {
            self.words.write_u32(key, 0)?;
        }
        regs.x[0] = 0;
        Ok(Exec::Done(SvcHandled::Kernel))
    }

    fn signal_condvar_waiter(&mut self, id: ThreadId) -> Result<(), KernelError> {
        let (addr, tag) = {
            let thread = self.thread(id)?;
            (thread.wait.address, thread.wait.tag)
        };
        self.lock_acquire_for(id, addr, tag)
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

    pub(crate) fn lock_handoff(&mut self, addr: u64) -> Result<(), KernelError> {
        let Some(id) = self.best_of(self.lock_waiters.ids(addr))? else {
            self.words.write_u32(addr, 0)?;
            return Ok(());
        };
        let more = self.lock_waiters.len(addr) > 1;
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
        // The condvar membership ends here. The thread stays blocked, now on the mutex.
        self.clear_wait_membership(id)?;
        if platform::frame_trace::selected_guest_active(id.raw()) {
            let thread = self.thread(id)?;
            platform::frame_trace::guest_event(
                "guest_wait_retarget",
                id.raw(),
                format_args!(
                    "actor={:?} old_seq={} seq={seq} address={addr} object={owner}",
                    self.acting.map(ThreadId::raw),
                    thread.wait.seq,
                ),
            );
        }
        {
            let thread = self.thread_mut(id)?;
            thread.sched = SchedState::Lock;
            thread.wait.kind = WaitKind::Lock;
            thread.wait.address = addr;
            thread.wait.tag = tag;
            thread.wait.seq = seq;
            thread.wait.object = u64::from(owner);
        }
        self.lock_waiters.insert(addr, id);
        self.core_kick()
    }

    fn finish_wait(
        &mut self,
        id: ThreadId,
        kind: WaitKind,
        ns: i64,
        regs: &mut Registers,
    ) -> Result<Exec, KernelError> {
        match self.begin_wait(id, kind, ns)? {
            WaitStart::TimedOut => {
                regs.x[0] = u64::from(KernelResult::Timeout.code());
                Ok(Exec::Done(SvcHandled::Kernel))
            }
            WaitStart::Parked => Ok(Exec::Parked),
        }
    }
}

// Mutex waiters indexed by address and creation order for direct donation.
#[derive(Debug, Default)]
pub(crate) struct LockQueue {
    addresses: AddressQueue,
    donors: BTreeSet<u64>,
}

impl LockQueue {
    pub(crate) fn insert(&mut self, address: u64, id: ThreadId) {
        assert!(self.donors.insert(id.raw()), "duplicate lock donor");
        self.addresses.insert(address, id);
    }

    pub(crate) fn remove(&mut self, address: u64, id: ThreadId) {
        self.addresses.remove(address, id);
        assert!(self.donors.remove(&id.raw()), "missing lock donor");
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.donors.is_empty()
    }

    pub(crate) fn len(&self, address: u64) -> usize {
        self.addresses.len(address)
    }

    pub(crate) fn ids(&self, address: u64) -> impl Iterator<Item = ThreadId> + '_ {
        self.addresses.ids(address)
    }

    pub(crate) fn donors(&self) -> impl Iterator<Item = ThreadId> + '_ {
        // Membership alone survives operations. Owner words and effective
        // priorities must still be observed afresh at each scheduling decision.
        self.donors.iter().copied().map(ThreadId::from_raw)
    }
}
