//! Preemption of a virtual-core owner.
//!
//! A strictly better waiter marks the worst worse owner. The owner yields at its next
//! checkpoint, unless `TLR+0x100` is set: then the flag at `TLR+0x102` is set and
//! SVC 0x36 performs the switch. A waiter never takes a live owner's core itself.
//!
//! A remote `SetThreadCoreMask` that removes the owner's core sets
//! `affinity_handoff`. That fact stays independent of `prefix.preempt`, so a
//! later mask that allows the core again still honors a better waiter.

use crate::id::{CORE_COUNT, CoreId, KernelError, ThreadId};
use crate::thread::{TLR_DISABLE_COUNT, TLR_INTERRUPT_FLAG};

impl crate::Kernel {
    pub(crate) fn preemption_disabled(&self, id: ThreadId) -> Result<bool, KernelError> {
        let tlr = self.thread(id)?.tlr;
        Ok(self.words.read_u16(tlr + TLR_DISABLE_COUNT)? != 0)
    }

    pub(crate) fn better_waiter(&self, id: ThreadId, core: CoreId) -> Result<bool, KernelError> {
        self.thread(id)?;
        let waiters = self.cores.eligible(core);
        if waiters.is_empty() {
            return Ok(false);
        }
        let priorities = self.priorities(std::iter::once(id).chain(waiters.iter().copied()))?;
        let mine = priorities.get(id)?;
        for &waiter in waiters {
            if priorities.get(waiter)? < mine {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) fn checkpoint(&mut self, id: ThreadId) -> Result<(), KernelError> {
        if self.thread(id)?.affinity_handoff {
            self.finish_affinity_handoff(id)?;
        }
        if self.thread(id)?.prefix.preempt == 0 {
            return Ok(());
        }
        let better = match self.thread(id)?.current_core {
            Some(core) => self.better_waiter(id, core)?,
            None => false,
        };
        if better && self.preemption_disabled(id)? {
            let tlr = self.thread(id)?.tlr;
            self.words.write_u16(tlr + TLR_INTERRUPT_FLAG, 1)?;
            self.thread_mut(id)?.prefix.preempt = 0;
            return Ok(());
        }
        if better {
            self.core_put(id)?;
            self.enqueue_core_wait(id)?;
            return Ok(());
        }
        self.thread_mut(id)?.prefix.preempt = 0;
        Ok(())
    }

    /// One waiter claims the worst owner that is strictly worse than it.
    pub(crate) fn core_kick(&mut self) -> Result<(), KernelError> {
        if self.cores.wait.is_empty() {
            return Ok(());
        }
        let priorities = self.priorities(
            self.cores
                .owners
                .iter()
                .flatten()
                .copied()
                .chain(self.cores.wait.iter().copied()),
        )?;
        let mut owners: [Option<(ThreadId, u8, bool)>; CORE_COUNT] = [None; CORE_COUNT];
        for index in 0..CORE_COUNT {
            let Some(id) = self.cores.owners[index] else {
                continue;
            };
            owners[index] = Some((
                id,
                priorities.get(id)?,
                // Priority preemption only. An affinity handoff must not look
                // like this mark, or a cancelled handoff drops the waiter.
                self.thread(id)?.prefix.preempt != 0,
            ));
        }
        let mut waiters = Vec::new();
        for &id in &self.cores.wait {
            waiters.push((
                id,
                priorities.get(id)?,
                self.thread(id)?.core_seq,
                self.thread(id)?.affinity,
            ));
        }
        waiters.sort_by(|left, right| left.1.cmp(&right.1).then(left.2.cmp(&right.2)));
        let mut claimed = 0u32;
        for waiter in &waiters {
            if claimed == (1 << CORE_COUNT) - 1 {
                break;
            }
            let Some(index) = self.kick_core(&owners, waiter, claimed) else {
                continue;
            };
            claimed |= 1 << index;
            let (owner, prio, already) = owners[index].unwrap();
            if self.thread(waiter.0)?.target != Some(owner) {
                self.thread_mut(waiter.0)?.target = Some(owner);
                self.native_wake(waiter.0);
            }
            if already {
                continue;
            }
            self.native_wake(waiter.0);
            self.revoke_native_owner(owner);
            self.revoke_native_return(owner);
            self.thread_mut(owner)?.prefix.preempt = 1;
            owners[index] = Some((owner, prio, true));
        }
        Ok(())
    }

    fn kick_core(
        &self,
        owners: &[Option<(ThreadId, u8, bool)>],
        waiter: &(ThreadId, u8, u64, crate::id::AffinityMask),
        claimed: u32,
    ) -> Option<usize> {
        let mut chosen: Option<usize> = None;
        for index in 0..CORE_COUNT {
            if claimed & (1 << index) != 0 {
                continue;
            }
            let Some((_, owner_prio, _)) = owners[index] else {
                continue;
            };
            let core = CoreId::new(index as u8).unwrap();
            if !waiter.3.allows(core) || owner_prio <= waiter.1 {
                continue;
            }
            let take = match chosen {
                None => true,
                Some(other) => {
                    let (_, other_prio, other_preempt) = owners[other].unwrap();
                    let this_preempt = owners[index].unwrap().2;
                    owner_prio > other_prio
                        || (owner_prio == other_prio && this_preempt && !other_preempt)
                }
            };
            if take {
                chosen = Some(index);
            }
        }
        chosen
    }

    fn disallowed_core(&self, id: ThreadId) -> Result<bool, KernelError> {
        let thread = self.thread(id)?;
        Ok(thread
            .current_core
            .is_some_and(|core| !thread.affinity.allows(core)))
    }

    /// The owner is still on a core a remote mask removed. Preemption-disable defers
    /// to SVC 0x36. Cancelling the handoff leaves `prefix.preempt` for the caller.
    fn finish_affinity_handoff(&mut self, id: ThreadId) -> Result<(), KernelError> {
        if !self.disallowed_core(id)? {
            self.thread_mut(id)?.affinity_handoff = false;
            return Ok(());
        }
        if self.preemption_disabled(id)? {
            let tlr = self.thread(id)?.tlr;
            self.words.write_u16(tlr + TLR_INTERRUPT_FLAG, 1)?;
            return Ok(());
        }
        self.thread_mut(id)?.affinity_handoff = false;
        self.core_put(id)?;
        self.core_take(id)?;
        Ok(())
    }

    /// SVC 0x36. Returns whether the caller is running again.
    pub(crate) fn ap_sync(&mut self, id: ThreadId) -> Result<bool, KernelError> {
        let tlr = self.thread(id)?.tlr;
        self.words.write_u16(tlr + TLR_INTERRUPT_FLAG, 0)?;
        if self.thread(id)?.affinity_handoff {
            self.thread_mut(id)?.affinity_handoff = false;
            if self.disallowed_core(id)? {
                self.core_put(id)?;
                return Ok(self.core_take(id)?);
            }
        }
        let Some(core) = self.thread(id)?.current_core else {
            return Ok(true);
        };
        if !self.better_waiter(id, core)? {
            return Ok(true);
        }
        self.core_put(id)?;
        self.enqueue_core_wait(id)?;
        Ok(false)
    }
}
