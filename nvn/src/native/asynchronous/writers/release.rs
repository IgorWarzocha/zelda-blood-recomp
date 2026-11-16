//! Notification belongs to waiters registered under the predicate's owner.
use super::Writers;
use std::sync::{
    Condvar, LockResult, MutexGuard,
    atomic::{AtomicU64, AtomicUsize, Ordering},
};

#[derive(Default)]
pub(super) struct Release {
    changed: Condvar,
    waiters: AtomicUsize,
}

impl Release {
    /// Every predicate check and registration uses this coordinator's Writers
    /// guard. The condvar alone atomically releases it while entering the wait.
    pub(super) fn wait<'a>(
        &self,
        guard: MutexGuard<'a, Writers>,
    ) -> LockResult<MutexGuard<'a, Writers>> {
        self.waiters
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_add(1))
            .expect("writer wait registration exhausted");
        let registered = Registered(&self.waiters);
        REGISTRATIONS.fetch_add(1, Ordering::Relaxed);
        let result = self.changed.wait(guard);
        // Both Ok and PoisonError retain the reacquired Writers guard here.
        // Unwinding also drops Registered; no abandoned waiter stays counted.
        drop(registered);
        result
    }

    /// Call after publishing the predicate or failure under Writers. A waiter
    /// arriving after a zero observation must acquire that owner and recheck
    /// its already-updated predicate before it can register and sleep.
    pub(super) fn notify_all(&self) {
        let registered = self.waiters.load(Ordering::Acquire) != 0;
        if registered {
            self.changed.notify_all();
        }
        record_notification(registered);
    }
}

struct Registered<'a>(&'a AtomicUsize);

impl Drop for Registered<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

static REQUESTS: AtomicU64 = AtomicU64::new(0);
static WITHOUT_WAITERS: AtomicU64 = AtomicU64::new(0);
static SENT: AtomicU64 = AtomicU64::new(0);
static REGISTRATIONS: AtomicU64 = AtomicU64::new(0);

fn record_notification(sent: bool) {
    if sent {
        SENT.fetch_add(1, Ordering::Relaxed);
    } else {
        WITHOUT_WAITERS.fetch_add(1, Ordering::Relaxed);
    }
    let requests = REQUESTS.fetch_add(1, Ordering::Relaxed) + 1;
    if requests >= 4096 && requests.is_power_of_two() {
        eprintln!(
            "nvn.writer_release requests={requests} without_waiters={} notifications_sent={} wait_registrations={}",
            WITHOUT_WAITERS.load(Ordering::Relaxed),
            SENT.load(Ordering::Relaxed),
            REGISTRATIONS.load(Ordering::Relaxed),
        );
    }
}
