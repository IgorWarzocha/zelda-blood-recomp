//! Wait list. Wake order is the lowest raw priority, then the smallest `seq`.
//!
//! `ns == 0` times out without releasing the core. Any other wait releases it first.

use crate::id::WaitKind;
use crate::id::{KernelError, KernelResult, ThreadId};
use crate::phase::{After, Finish, Phase};
use crate::thread::SchedState;
use std::collections::HashMap;

pub(crate) enum WaitStart {
    TimedOut,
    Parked,
}

impl crate::Kernel {
    /// Lowest raw priority, then the smallest wait sequence. The ids are one bucket.
    pub(crate) fn best_of(
        &self,
        ids: impl IntoIterator<Item = ThreadId>,
    ) -> Result<Option<ThreadId>, KernelError> {
        let mut best: Option<(u8, u64, ThreadId)> = None;
        for id in ids {
            let thread = self.thread(id)?;
            let prio = thread.priority.raw();
            let seq = thread.wait.seq;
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
        Ok(best.map(|(_, _, id)| id))
    }

    /// Raw priority and wait sequence cannot change during a signal's kernel
    /// operation. Freeze their order once, before waking or moving its members.
    pub(crate) fn ordered_waiters(
        &self,
        ids: impl IntoIterator<Item = ThreadId>,
        capacity: usize,
    ) -> Result<Vec<(u8, u64, ThreadId)>, KernelError> {
        let mut ordered = Vec::with_capacity(capacity);
        for id in ids {
            let thread = self.thread(id)?;
            ordered.push((thread.priority.raw(), thread.wait.seq, id));
        }
        ordered.sort_unstable_by_key(|&(priority, seq, _)| (priority, seq));
        Ok(ordered)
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
        self.clear_wait_membership(id)?;
        if platform::frame_trace::guest_event_enabled("guest_wait_wake", id.raw()) {
            let thread = self.thread(id)?;
            platform::frame_trace::guest_event(
                "guest_wait_wake",
                id.raw(),
                format_args!(
                    "actor={:?} kind={:?} address={} key={} object={} seq={} result={result} kernel_ns={}",
                    self.acting.map(ThreadId::raw),
                    thread.wait.kind,
                    thread.wait.address,
                    thread.wait.key,
                    thread.wait.object,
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
            return Ok(WaitStart::TimedOut);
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
        self.admit_blocked(id, kind)?;
        if platform::frame_trace::guest_event_enabled("guest_wait_admit", id.raw()) {
            let thread = self.thread(id)?;
            platform::frame_trace::guest_event(
                "guest_wait_admit",
                id.raw(),
                format_args!(
                    "kind={kind:?} address={} key={} object={} seq={seq} deadline={deadline:?} kernel_ns={}",
                    thread.wait.address, thread.wait.key, thread.wait.object, self.now_ns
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
            return Ok(WaitStart::TimedOut);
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
        self.clear_wait_membership(id)?;
        if platform::frame_trace::guest_event_enabled("guest_wait_timeout", id.raw()) {
            let thread = self.thread(id)?;
            platform::frame_trace::guest_event(
                "guest_wait_timeout",
                id.raw(),
                format_args!(
                    "kind={:?} address={} seq={} deadline={:?} kernel_ns={}",
                    thread.wait.kind,
                    thread.wait.address,
                    thread.wait.seq,
                    thread.deadline,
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
        // Another kernel entry may observe this deadline before the sleeper's
        // own timer. The continuation must not stay parked on a finished wait.
        self.native_wake(id);
        self.park_result(id, code)
    }

    fn admit_blocked(&mut self, id: ThreadId, kind: WaitKind) -> Result<(), KernelError> {
        match kind {
            WaitKind::Address => {
                let address = self.thread(id)?.wait.address;
                self.address_waiters.insert(address, id);
            }
            WaitKind::Lock => {
                let address = self.thread(id)?.wait.address;
                self.lock_waiters.insert(address, id);
            }
            WaitKind::Condvar => {
                let key = self.thread(id)?.wait.key;
                self.condvar_waiters.insert(key, id);
            }
            WaitKind::Sync => self.admit_sync(id)?,
            WaitKind::None => {}
        }
        Ok(())
    }

    pub(crate) fn clear_wait_membership(&mut self, id: ThreadId) -> Result<(), KernelError> {
        let (blocked, kind, address, key) = {
            let thread = self.thread(id)?;
            (
                thread.phase == Phase::Blocked,
                thread.wait.kind,
                thread.wait.address,
                thread.wait.key,
            )
        };
        if !blocked {
            return Ok(());
        }
        match kind {
            WaitKind::Address => self.address_waiters.remove(address, id),
            WaitKind::Lock => self.lock_waiters.remove(address, id),
            WaitKind::Condvar => self.condvar_waiters.remove(key, id),
            WaitKind::Sync => self.sync_waiters.remove(id),
            WaitKind::None => {}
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

// Exact live address membership; wake order stays with priority/seq.
#[derive(Debug)]
struct Bucket {
    first: ThreadId,
    rest: Vec<ThreadId>,
}

#[derive(Debug, Default)]
pub(crate) struct AddressQueue(HashMap<u64, Bucket>);

impl AddressQueue {
    pub fn insert(&mut self, address: u64, id: ThreadId) {
        match self.0.entry(address) {
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(Bucket {
                    first: id,
                    rest: Vec::new(),
                });
            }
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                let bucket = entry.get_mut();
                assert!(bucket.first != id && !bucket.rest.contains(&id));
                bucket.rest.push(id);
            }
        }
    }

    pub fn remove(&mut self, address: u64, id: ThreadId) {
        let mut entry = match self.0.entry(address) {
            std::collections::hash_map::Entry::Occupied(entry) => entry,
            std::collections::hash_map::Entry::Vacant(_) => panic!("missing address waiter"),
        };
        let bucket = entry.get_mut();
        if bucket.first == id {
            if let Some(next) = bucket.rest.pop() {
                bucket.first = next;
            } else {
                entry.remove();
            }
        } else {
            let index = bucket
                .rest
                .iter()
                .position(|&other| other == id)
                .expect("missing address waiter in bucket");
            bucket.rest.swap_remove(index);
        }
    }

    pub fn len(&self, address: u64) -> usize {
        self.0
            .get(&address)
            .map_or(0, |bucket| 1 + bucket.rest.len())
    }

    pub fn ids(&self, address: u64) -> impl Iterator<Item = ThreadId> + '_ {
        self.0
            .get(&address)
            .into_iter()
            .flat_map(|bucket| std::iter::once(bucket.first).chain(bucket.rest.iter().copied()))
    }
}
