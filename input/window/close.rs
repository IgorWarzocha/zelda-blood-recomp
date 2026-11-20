use std::sync::atomic::{AtomicBool, Ordering};

use platform::sync::{Notifications, Subscription};

static CLOSED: AtomicBool = AtomicBool::new(false);
static CHANGED: Notifications = Notifications::new();

pub(super) fn request() {
    CLOSED.store(true, Ordering::Release);
    CHANGED.notify();
    super::hooks::closed();
}

pub(super) fn requested() -> bool {
    CLOSED.load(Ordering::Acquire)
}

pub(super) fn reset() {
    CLOSED.store(false, Ordering::Release);
}

pub(super) fn subscribe(callback: impl Fn() + Send + Sync + 'static) -> Subscription {
    // The sticky flag covers a request published before registration. A
    // concurrent close may call twice; cancellation consumers are idempotent.
    let callback = std::sync::Arc::new(callback);
    let delivery = callback.clone();
    let subscription = CHANGED.subscribe(move || delivery());
    if requested() {
        callback();
    }
    subscription
}
