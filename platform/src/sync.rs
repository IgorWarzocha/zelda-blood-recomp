//! Host notification list.
//!
//! Exclusive host locks live at their owners as `parking_lot::Mutex`.
//! One-time host initialisation uses `std::sync::Once`.

use std::sync::{Arc, Mutex, Weak};

type Callback = dyn Fn() + Send + Sync;

/// Owns a notification registration. In-flight deliveries may race with
/// dropping it; a wake grants attention, not a result.
pub struct Subscription {
    _callback: Arc<Callback>,
}

#[derive(Default)]
pub struct Notifications {
    callbacks: Mutex<Vec<Weak<Callback>>>,
}

impl Notifications {
    pub const fn new() -> Self {
        Self {
            callbacks: Mutex::new(Vec::new()),
        }
    }

    /// Register before checking the producer predicate.
    pub fn subscribe(&self, callback: impl Fn() + Send + Sync + 'static) -> Subscription {
        let callback: Arc<Callback> = Arc::new(callback);
        let mut callbacks = self.callbacks.lock().unwrap_or_else(|e| e.into_inner());
        callbacks.retain(|callback| callback.strong_count() != 0);
        callbacks.push(Arc::downgrade(&callback));
        Subscription {
            _callback: callback,
        }
    }

    /// Publish after changing the producer predicate and releasing its lock.
    pub fn notify(&self) {
        let active = {
            let mut callbacks = self.callbacks.lock().unwrap_or_else(|e| e.into_inner());
            let mut active = Vec::new();
            callbacks.retain(|callback| {
                if let Some(callback) = callback.upgrade() {
                    active.push(callback);
                    true
                } else {
                    false
                }
            });
            active
        };
        for callback in active {
            callback();
        }
    }
}
