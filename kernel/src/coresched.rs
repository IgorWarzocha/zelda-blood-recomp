//! Virtual-core acquire and release.
//!
//! A thread holds one core while it runs guest code. `core_put` hands that core to the
//! best waiter: lowest effective priority, then earliest `core_seq`.

use crate::core::{CoreGate, PreemptMode};
use crate::id::WaitKind;
use crate::id::{CORE_MASK, CoreId, Fault, KernelError, ThreadId, WAITERS_BIT};
use crate::phase::Phase;
use crate::thread::SchedState;

impl crate::Kernel {
    pub fn set_core_gate(&mut self, gate: CoreGate) {
        self.cores.gate = Some(gate);
    }

    pub fn set_preempt_mode(&mut self, mode: PreemptMode) {
        self.host_track = !matches!(mode, PreemptMode::Off);
        self.cores.preempt = Some(mode);
    }

    pub(crate) fn ensure_config(&mut self) {
        if self.cores.gate.is_none() {
            self.cores.gate = Some(CoreGate::OneThreadPerCore);
        }
        if self.cores.preempt.is_none() {
            self.cores.preempt = Some(PreemptMode::Interrupt);
            self.host_track = true;
        }
    }

    pub(crate) fn cores_on(&mut self) -> bool {
        self.ensure_config();
        matches!(self.cores.gate, Some(CoreGate::OneThreadPerCore))
    }

    pub(crate) fn bump_seq(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    /// Raw priority when preemption is off. Otherwise the best lock waiter this thread owns.
    pub(crate) fn effective_priority(&self, id: ThreadId) -> Result<u8, KernelError> {
        let raw = self.thread(id)?.priority.raw();
        if matches!(self.cores.preempt, Some(PreemptMode::Off)) {
            return Ok(raw);
        }
        let handle = self.thread(id)?.handle.raw();
        let waiters: Vec<(u8, u64)> = self
            .threads
            .threads
            .iter()
            .filter(|thread| {
                thread.phase == Phase::Blocked
                    && thread.wait.kind == WaitKind::Lock
                    && thread.wait.address != 0
                    && thread.priority.raw() < raw
            })
            .map(|thread| (thread.priority.raw(), thread.wait.address))
            .collect();
        let mut best = raw;
        for (prio, addr) in waiters {
            if prio < best && self.words.read_u32(addr)? & !WAITERS_BIT == handle {
                best = prio;
            }
        }
        Ok(best)
    }

    pub(crate) fn mark_running(&mut self, id: ThreadId) -> Result<(), KernelError> {
        self.cores.dequeue(id);
        let thread = self.thread_mut(id)?;
        thread.phase = Phase::Running;
        thread.sched = SchedState::Run;
        Ok(())
    }

    pub(crate) fn core_put(&mut self, id: ThreadId) -> Result<(), KernelError> {
        let Some(core) = self.thread(id)?.current_core else {
            return Ok(());
        };
        {
            let thread = self.thread_mut(id)?;
            thread.current_core = None;
            thread.prefix.preempt = 0;
        }
        self.cores.clear(core);
        self.core_grant(core)
    }

    pub(crate) fn core_grant(&mut self, core: CoreId) -> Result<(), KernelError> {
        let mut best: Option<(u8, u64, ThreadId)> = None;
        for id in self.cores.wait.clone() {
            if !self.thread(id)?.affinity.allows(core) {
                continue;
            }
            let prio = self.effective_priority(id)?;
            let seq = self.thread(id)?.core_seq;
            let win = match best {
                None => true,
                Some((best_prio, best_seq, _)) => {
                    prio < best_prio || (prio == best_prio && seq < best_seq)
                }
            };
            if win {
                best = Some((prio, seq, id));
            }
        }
        let Some((_, _, id)) = best else {
            return Ok(());
        };
        self.cores.dequeue(id);
        self.cores.assign(core, id);
        self.thread_mut(id)?.current_core = Some(core);
        Ok(())
    }

    /// `true` when the thread may run. A queued waiter stays queued until [`Self::core_grant`].
    pub(crate) fn core_take(&mut self, id: ThreadId) -> Result<bool, KernelError> {
        if !self.cores_on() {
            self.mark_running(id)?;
            return Ok(true);
        }
        if self.thread(id)?.current_core.is_some() {
            self.mark_running(id)?;
            return Ok(true);
        }
        if self.thread(id)?.phase == Phase::CoreWait {
            return Ok(false);
        }
        let affinity = self.thread(id)?.affinity;
        if affinity.bits() & CORE_MASK == 0 {
            return Err(KernelError::Fatal(Fault::EmptyCoreMask));
        }
        let ideal = self.thread(id)?.ideal_core;
        if let Some(core) = self.cores.find_free(ideal, affinity) {
            self.cores.assign(core, id);
            self.thread_mut(id)?.current_core = Some(core);
            self.mark_running(id)?;
            return Ok(true);
        }
        self.enqueue_core_wait(id)?;
        Ok(false)
    }

    /// The thread has no core. It waits instead of moving to some other free core.
    pub(crate) fn enqueue_core_wait(&mut self, id: ThreadId) -> Result<(), KernelError> {
        let seq = self.bump_seq();
        let now = self.now_ns;
        {
            let thread = self.thread_mut(id)?;
            thread.phase = Phase::CoreWait;
            thread.sched = SchedState::Core;
            thread.current_core = None;
            thread.core_seq = seq;
            thread.target = None;
            thread.prefix.preempt = 0;
            thread.waited_since = now;
        }
        self.cores.enqueue(id);
        self.core_kick()?;
        Ok(())
    }
}
