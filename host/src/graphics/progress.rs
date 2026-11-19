//! Progress signals select waiters; only locked admission grants work.
use crate::native_threads::Wake;
use std::sync::Arc;

#[derive(Default)]
pub(crate) struct Progress {
    pub(crate) guest: Arc<Wake>,
    #[cfg(feature = "legacy-nvn")]
    pub(super) capture: Arc<Wake>,
    #[cfg(feature = "legacy-nvn")]
    pub(super) visibility: Arc<Wake>,
    #[cfg(feature = "legacy-nvn")]
    pub(super) replay: Wake,
    #[cfg(feature = "legacy-nvn")]
    pub(super) completion: Wake,
}

impl Progress {
    pub(crate) fn stop_guests(&self) {
        self.guest.notify_stop();
        // The native fault broker has no guest scheduler wake.
        #[cfg(feature = "legacy-nvn")]
        self.visibility.notify();
    }
}

#[cfg(feature = "legacy-nvn")]
impl Progress {
    pub(super) fn queue_changed(&self) {
        self.replay.notify();
        self.guest.notify();
    }

    pub(super) fn capture_released(&self) {
        self.capture.notify();
        self.queue_changed();
    }

    pub(super) fn replay_committed(&self) {
        self.completion.notify();
        self.visibility.notify();
        self.guest.notify();
    }

    pub(super) fn completion_committed(&self) {
        self.replay.notify();
        self.visibility.notify();
        self.guest.notify();
    }

    pub(super) fn visibility_committed(&self, completion_pending: bool) {
        // Guarded publication can return the renderer with a new physical
        // receipt. The worker must see it even if no more jobs are enqueued.
        if completion_pending {
            self.completion.notify();
        }
        self.completion_committed();
    }
}
