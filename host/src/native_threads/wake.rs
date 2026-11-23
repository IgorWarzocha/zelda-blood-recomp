//! Process-owned progress, independent of guest TLS and virtual-core permits.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, Weak};
use std::time::Duration;

#[derive(Default)]
pub(crate) struct Wake {
    generation: AtomicU64,
    waiters: AtomicUsize,
    state: Mutex<State>,
    ready: Condvar,
}

#[derive(Default)]
struct State {
    next_subscription: u64,
    subscribers: Vec<(u64, Weak<Wake>)>,
    callbacks: Vec<(u64, Weak<Notification>)>,
    stop_subscribers: Vec<Weak<Wake>>,
}

type Notification = dyn Fn() + Send + Sync;

/// Forward graphics progress only while this guest is waiting on graphics.
pub(super) struct Subscription {
    source: Arc<Wake>,
    id: u64,
}

/// Keep a foreign progress target alive for exactly the subscribing owner's life.
pub(crate) struct CallbackSubscription {
    _subscription: Subscription,
    _callback: Arc<Notification>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let mut state = self.source.state.lock().unwrap_or_else(|e| e.into_inner());
        state.subscribers.retain(|(id, _)| *id != self.id);
        state.callbacks.retain(|(id, _)| *id != self.id);
    }
}

impl Wake {
    /// Take this before inspecting the producer's state, not after it.
    pub(crate) fn snapshot(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Publish state before calling this. Notification grants no guest result.
    pub(crate) fn notify(&self) {
        self.publish(false);
    }

    /// Rare process fault/stop: also wake scheduler-parked continuations.
    pub(crate) fn notify_stop(&self) {
        self.publish(true);
    }

    pub(super) fn register_stop(&self, guest: &Arc<Wake>) {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .stop_subscribers
            .push(Arc::downgrade(guest));
    }

    fn publish(&self, stopping: bool) {
        let (subscribers, callbacks): (Vec<_>, Vec<_>) = {
            let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
            // Keep publication under the waiter mutex so checking the atomic
            // predicate and entering the condvar wait cannot lose a wake.
            let generation = self.generation.load(Ordering::Relaxed).wrapping_add(1);
            self.generation.store(generation, Ordering::Release);
            // Registrations are created under this same predicate mutex.
            // A later waiter must observe this generation before sleeping.
            if self.waiters.load(Ordering::Acquire) != 0 {
                self.ready.notify_all();
            }
            let active = state.subscribers.iter().map(|(_, wake)| wake);
            let stopped = state.stop_subscribers.iter().filter(|_| stopping);
            let subscribers = active.chain(stopped).filter_map(Weak::upgrade).collect();
            let callbacks = state
                .callbacks
                .iter()
                .filter_map(|(_, callback)| callback.upgrade())
                .collect();
            (subscribers, callbacks)
        };
        // Never nest source and destination locks. A racing unsubscribe may
        // forward one harmless extra wake, never a fabricated ready result.
        for subscriber in subscribers {
            subscriber.notify();
        }
        for callback in callbacks {
            callback();
        }
    }

    pub(super) fn subscribe(self: &Arc<Self>, guest: &Arc<Wake>) -> Subscription {
        assert!(!Arc::ptr_eq(self, guest), "wake cannot subscribe to itself");
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let id = state.next_subscription;
        state.next_subscription = id.checked_add(1).expect("wake subscription IDs exhausted");
        state.subscribers.push((id, Arc::downgrade(guest)));
        Subscription {
            source: self.clone(),
            id,
        }
    }

    pub(crate) fn subscribe_callback(
        self: &Arc<Self>,
        callback: impl Fn() + Send + Sync + 'static,
    ) -> CallbackSubscription {
        let callback: Arc<Notification> = Arc::new(callback);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let id = state.next_subscription;
        state.next_subscription = id.checked_add(1).expect("wake subscription IDs exhausted");
        state.callbacks.push((id, Arc::downgrade(&callback)));
        CallbackSubscription {
            _subscription: Subscription {
                source: self.clone(),
                id,
            },
            _callback: callback,
        }
    }

    pub(crate) fn wait(&self, observed: u64, timeout: Option<Duration>) {
        self.wait_registered(observed, timeout);
    }

    /// Reports whether this caller registered for a wait, not whether the OS
    /// descheduled it. A changed generation before registration returns false.
    pub(crate) fn wait_registered(&self, observed: u64, timeout: Option<Duration>) -> bool {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        // Measure only a sampled callback's eligible condvar wait, not wake
        // mutex contention or a generation that already changed. This span
        // still includes condvar reacquisition and OS scheduling delay.
        let eligible = self.generation.load(Ordering::Acquire) == observed
            && timeout.is_none_or(|timeout| !timeout.is_zero());
        let park = if eligible {
            crate::native::statistics::park_enter()
        } else {
            None
        };
        let registered = eligible.then(|| Registered::new(&self.waiters));
        let state = if let Some(timeout) = timeout {
            self.ready
                .wait_timeout_while(state, timeout, |_| self.snapshot() == observed)
                .unwrap_or_else(|e| e.into_inner())
                .0
        } else {
            self.ready
                .wait_while(state, |_| self.snapshot() == observed)
                .unwrap_or_else(|e| e.into_inner())
        };
        // Both successful and poisoned waits have reacquired State. Keep the
        // registration until that point; unwinding also removes it lock-free.
        drop(registered);
        drop(state);
        crate::native::statistics::park_exit(park);
        eligible
    }
}

struct Registered<'a>(&'a AtomicUsize);

impl<'a> Registered<'a> {
    fn new(waiters: &'a AtomicUsize) -> Self {
        waiters
            .try_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                count.checked_add(1)
            })
            .expect("native wake wait registration exhausted");
        Self(waiters)
    }
}

impl Drop for Registered<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}
