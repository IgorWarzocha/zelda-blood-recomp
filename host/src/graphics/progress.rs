//! Progress signals select waiters; only locked admission grants work.
use crate::native_threads::Wake;
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct Progress {
    pub(crate) guest: Arc<Wake>,
}

impl Progress {
    pub(crate) fn stop_guests(&self) {
        self.guest.notify_stop();
    }
}
