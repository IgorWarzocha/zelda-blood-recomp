//! Virtual-core acquire and release.
//!
//! A thread holds one core while it runs guest code. `core_put` hands that core to the
//! best waiter: lowest effective priority, then earliest `core_seq`.

use crate::core::{CoreGate, PreemptMode};
use crate::id::{CORE_MASK, CoreId, Fault, KernelError, ThreadId};
use crate::phase::Phase;
use crate::thread::SchedState;

impl crate::Kernel {
    pub fn set_core_gate(&mut self, gate: CoreGate) {
        self.cores.gate = Some(gate);
        // Changing the global gate changes eligibility of every core waiter.
        // Ordinary clock/checkpoint polls use transition-owned membership.
        let ids: Vec<_> = self
            .threads
            .threads
            .iter()
            .map(|thread| thread.id)
            .collect();
        for id in ids {
            self.refresh_progress(id);
        }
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

    pub(crate) fn mark_running(&mut self, id: ThreadId) -> Result<(), KernelError> {
        if self.thread(id)?.phase != Phase::Running {
            if platform::frame_trace::guest_event_enabled("guest_core_running", id.raw()) {
                let thread = self.thread(id)?;
                platform::frame_trace::guest_event(
                    "guest_core_running",
                    id.raw(),
                    format_args!(
                        "actor={:?} previous={:?} core={:?} wait_seq={} core_seq={}",
                        self.acting.map(ThreadId::raw),
                        thread.phase,
                        thread.current_core,
                        thread.wait.seq,
                        thread.core_seq,
                    ),
                );
            }
            self.native_wake(id);
        }
        self.cores.dequeue(id);
        let thread = self.thread_mut(id)?;
        thread.phase = Phase::Running;
        thread.sched = SchedState::Run;
        self.progress.remove(id);
        Ok(())
    }

    pub(crate) fn core_put(&mut self, id: ThreadId) -> Result<(), KernelError> {
        self.revoke_native_owner(id);
        self.revoke_native_return(id);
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
        let candidates = self.cores.eligible(core);
        let Some(&first) = candidates.first() else {
            return Ok(());
        };
        let id = if candidates.len() == 1 {
            first
        } else {
            let priorities = self.priorities(candidates.iter().copied())?;
            let mut best: Option<(u8, u64, ThreadId)> = None;
            for &id in candidates {
                let prio = priorities.get(id)?;
                let seq = self.thread(id)?.core_seq;
                if best.is_none_or(|old| (prio, seq) < (old.0, old.1)) {
                    best = Some((prio, seq, id));
                }
            }
            best.expect("multiple eligible core waiters").2
        };
        self.native_wake(id);
        self.cores.dequeue(id);
        self.cores.assign(core, id);
        self.thread_mut(id)?.current_core = Some(core);
        self.refresh_progress(id);
        if platform::frame_trace::guest_event_enabled("guest_core_grant", id.raw()) {
            let thread = self.thread(id)?;
            platform::frame_trace::guest_event(
                "guest_core_grant",
                id.raw(),
                format_args!(
                    "actor={:?} core={core:?} core_seq={}",
                    self.acting.map(ThreadId::raw),
                    thread.core_seq,
                ),
            );
        }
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
        self.cores.enqueue(id, self.thread(id)?.affinity);
        if platform::frame_trace::selected_guest_active(id.raw()) {
            platform::frame_trace::guest_event(
                "guest_core_queued",
                id.raw(),
                format_args!("core_seq={seq} kernel_ns={now}"),
            );
        }
        self.refresh_progress(id);
        self.core_kick()?;
        Ok(())
    }
}
