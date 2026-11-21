//! Preemption of a virtual-core owner.
//!
//! A strictly better waiter marks the worst worse owner. The owner yields at its next
//! checkpoint, unless `TLR+0x100` is set: then the flag at `TLR+0x102` is set and
//! SVC 0x36 performs the switch. Interrupt mode can also yield an owner in guest code
//! after it has been waited on for [`crate::core::PREEMPT_FIRST_WAIT_NS`].

use crate::core::{PREEMPT_FIRST_WAIT_NS, PREEMPT_RETRY_GAP_NS, PreemptMode};
use crate::id::{CORE_COUNT, CoreId, KernelError, ThreadId};
use crate::thread::{TLR_DISABLE_COUNT, TLR_INTERRUPT_FLAG};

impl crate::Kernel {
    pub(crate) fn preemption_disabled(&self, id: ThreadId) -> Result<bool, KernelError> {
        if matches!(self.cores.preempt, Some(PreemptMode::Off)) {
            return Ok(false);
        }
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
        self.ensure_config();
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

    /// SVC 0x36. Returns whether the caller is running again.
    pub(crate) fn ap_sync(&mut self, id: ThreadId) -> Result<bool, KernelError> {
        let tlr = self.thread(id)?.tlr;
        self.words.write_u16(tlr + TLR_INTERRUPT_FLAG, 0)?;
        if matches!(self.cores.preempt, Some(PreemptMode::Off)) {
            return Ok(true);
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

    pub(crate) fn async_preempt(&mut self) -> Result<(), KernelError> {
        if self.cores.preempt != Some(PreemptMode::Interrupt) {
            return Ok(());
        }
        for id in self.cores.wait.clone() {
            self.ap_try(id)?;
        }
        Ok(())
    }

    fn ap_try(&mut self, waiter: ThreadId) -> Result<(), KernelError> {
        let target = self.thread(waiter)?.target;
        let since = self.thread(waiter)?.waited_since;
        let Some(owner) = target else { return Ok(()) };
        if self.now_ns.saturating_sub(since) < PREEMPT_FIRST_WAIT_NS {
            return Ok(());
        }
        let core = self.thread(owner)?.current_core;
        let preempt = self.thread(owner)?.prefix.preempt;
        if core.is_none() || preempt == 0 || self.thread(owner)?.prefix.host_depth > 0 {
            return Ok(());
        }
        if self.preemption_disabled(owner)? {
            let tlr = self.thread(owner)?.tlr;
            self.words.write_u16(tlr + TLR_INTERRUPT_FLAG, 1)?;
            return Ok(());
        }
        let last = self.thread(owner)?.ap_last;
        if last != 0 && self.now_ns.saturating_sub(last) < PREEMPT_RETRY_GAP_NS {
            return Ok(());
        }
        self.thread_mut(owner)?.ap_last = self.now_ns;
        self.ap_yield(owner)
    }

    fn ap_yield(&mut self, id: ThreadId) -> Result<(), KernelError> {
        let preempt = self.thread(id)?.prefix.preempt != 0;
        let core = self.thread(id)?.current_core;
        let Some(core) = core else { return Ok(()) };
        if preempt && !self.preemption_disabled(id)? && self.better_waiter(id, core)? {
            self.core_put(id)?;
            let _ = self.core_take(id)?;
        }
        Ok(())
    }
}
