//! Wait list. Wake order is the lowest raw priority, then the smallest `seq`.
//!
//! `ns == 0` times out without releasing the core. Any other wait releases it first.

use crate::id::WaitKind;
use crate::id::{KernelError, KernelResult, ThreadId};
use crate::phase::{After, Finish, Phase};
use crate::thread::SchedState;

pub(crate) enum WaitStart {
    Ready(u32),
    Parked,
}

impl crate::Kernel {
    pub(crate) fn pick(&self, kind: WaitKind, value: u64) -> Option<ThreadId> {
        let mut best: Option<(u8, u64, ThreadId)> = None;
        for thread in &self.threads.threads {
            if thread.phase != Phase::Blocked || thread.wait.kind != kind {
                continue;
            }
            let field = if kind == WaitKind::Condvar {
                thread.wait.key
            } else {
                thread.wait.address
            };
            if field != value {
                continue;
            }
            let prio = thread.priority.raw();
            let win = match best {
                None => true,
                Some((best_prio, best_seq, _)) => {
                    prio < best_prio || (prio == best_prio && thread.wait.seq < best_seq)
                }
            };
            if win {
                best = Some((prio, thread.wait.seq, thread.id));
            }
        }
        best.map(|(_, _, id)| id)
    }

    pub(crate) fn park_result(&mut self, id: ThreadId, code: u32) -> Result<(), KernelError> {
        let sync = self.thread(id)?.sync.is_some();
        self.thread_mut(id)?.after = if sync {
            After::Sync(code)
        } else {
            After::Finish(Finish::x0(u64::from(code)))
        };
        Ok(())
    }

    pub(crate) fn wake(&mut self, id: ThreadId, result: u32) -> Result<(), KernelError> {
        if self.thread(id)?.phase != Phase::Blocked {
            return Ok(());
        }
        self.remove_address_waiter(id)?;
        if platform::frame_trace::active() {
            let thread = self.thread(id)?;
            platform::frame_trace::event(
                "guest_wait_wake",
                format_args!(
                    "guest={} actor={:?} kind={:?} address={} key={} seq={} result={result} kernel_ns={}",
                    id.raw(),
                    self.acting.map(ThreadId::raw),
                    thread.wait.kind,
                    thread.wait.address,
                    thread.wait.key,
                    thread.wait.seq,
                    self.now_ns
                ),
            );
        }
        self.timers.cancel(id);
        self.native_wake(id);
        let waker = self
            .acting
            .and_then(|actor| self.threads.get(actor).map(|thread| thread.handle.raw()))
            .unwrap_or(0);
        {
            let thread = self.thread_mut(id)?;
            thread.wait.kind = WaitKind::None;
            thread.woke = true;
            thread.wait.result = result;
            thread.waker = waker;
            thread.phase = Phase::NeedsCore;
            thread.deadline = None;
        }
        self.refresh_progress(id);
        self.park_result(id, result)
    }

    pub(crate) fn begin_wait(
        &mut self,
        id: ThreadId,
        kind: WaitKind,
        ns: i64,
    ) -> Result<WaitStart, KernelError> {
        if ns == 0 {
            return Ok(WaitStart::Ready(KernelResult::Timeout.code()));
        }
        self.core_put(id)?;
        let deadline = deadline(self.now_ns, ns);
        if let Some(end) = deadline {
            if self.now_ns >= end {
                return self.finish_timeout(id);
            }
        }
        let seq = self.bump_seq();
        {
            let thread = self.thread_mut(id)?;
            thread.phase = Phase::Blocked;
            thread.sched = sched_of(kind);
            thread.wait.kind = kind;
            thread.wait.seq = seq;
            thread.woke = false;
            thread.waker = 0;
            thread.deadline = deadline;
            thread.after = After::None;
        }
        self.timers.arm(id, crate::timers::Kind::Wait, deadline);
        self.progress.remove(id);
        if kind == WaitKind::Address {
            let address = self.thread(id)?.wait.address;
            self.address_waiters.insert(address, id);
        }
        if platform::frame_trace::active() {
            let thread = self.thread(id)?;
            platform::frame_trace::event(
                "guest_wait_admit",
                format_args!(
                    "guest={} kind={kind:?} address={} key={} seq={seq} deadline={deadline:?} kernel_ns={}",
                    id.raw(),
                    thread.wait.address,
                    thread.wait.key,
                    self.now_ns
                ),
            );
        }
        if kind == WaitKind::Lock {
            // The blocked lock waiter now donates priority. Core release ran
            // before publication, so refresh requests against the new owner
            // priorities rather than waiting for another core enqueue.
            self.core_kick()?;
        }
        Ok(WaitStart::Parked)
    }

    fn finish_timeout(&mut self, id: ThreadId) -> Result<WaitStart, KernelError> {
        let code = KernelResult::Timeout.code();
        if self.core_take(id)? {
            return Ok(WaitStart::Ready(code));
        }
        self.park_result(id, code)?;
        Ok(WaitStart::Parked)
    }

    pub(crate) fn expire_waits(&mut self) -> Result<(), KernelError> {
        for (id, deadline) in self.timers.take_due(crate::timers::Kind::Wait, self.now_ns) {
            if self.threads.get(id).is_some_and(|thread| {
                thread.phase == Phase::Blocked && thread.deadline == Some(deadline)
            }) {
                self.timeout_wait(id)?;
            }
        }
        Ok(())
    }

    fn timeout_wait(&mut self, id: ThreadId) -> Result<(), KernelError> {
        let code = KernelResult::Timeout.code();
        self.remove_address_waiter(id)?;
        if platform::frame_trace::active() {
            let thread = self.thread(id)?;
            platform::frame_trace::event(
                "guest_wait_timeout",
                format_args!(
                    "guest={} kind={:?} address={} seq={} kernel_ns={}",
                    id.raw(),
                    thread.wait.kind,
                    thread.wait.address,
                    thread.wait.seq,
                    self.now_ns
                ),
            );
        }
        {
            let thread = self.thread_mut(id)?;
            thread.wait.kind = WaitKind::None;
            thread.phase = Phase::NeedsCore;
            thread.deadline = None;
        }
        self.refresh_progress(id);
        self.park_result(id, code)
    }

    pub(crate) fn remove_address_waiter(&mut self, id: ThreadId) -> Result<(), KernelError> {
        let thread = self.thread(id)?;
        let address = (thread.phase == Phase::Blocked && thread.wait.kind == WaitKind::Address)
            .then_some(thread.wait.address);
        if let Some(address) = address {
            self.address_waiters.remove(address, id);
        }
        Ok(())
    }
}

fn deadline(now: u64, ns: i64) -> Option<u64> {
    if ns < 0 {
        return None;
    }
    now.checked_add(ns as u64)
}

fn sched_of(kind: WaitKind) -> SchedState {
    match kind {
        WaitKind::Lock => SchedState::Lock,
        WaitKind::Condvar => SchedState::Condvar,
        WaitKind::Address => SchedState::Address,
        WaitKind::Sync | WaitKind::None => SchedState::Sync,
    }
}
