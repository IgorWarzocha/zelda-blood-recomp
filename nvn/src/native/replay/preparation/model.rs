//! Independent preparation units. Driver submissions grow while sources arrive.
use std::time::Instant;

#[derive(Clone, Copy, Default)]
pub(in crate::native::replay) struct SourceProgress {
    pub examined: usize,
    pub total: usize,
    pub typed_done: usize,
    pub typed_total: usize,
    pub active: usize,
}

#[derive(Clone, Copy, Default)]
pub(super) struct DriverProgress {
    pub ready: usize,
    pub accepted: usize,
    pub receiving: bool,
    pub backpressured: bool,
}

pub(super) struct Model {
    pub started: Instant,
    pub sources: Option<SourceProgress>,
    pub driver: Option<DriverProgress>,
    pub startup: (&'static str, usize, usize),
    pub ready: bool,
    pub capture_only: bool,
}

impl Model {
    pub fn new(capture_only: bool) -> Self {
        Self {
            started: Instant::now(),
            sources: None,
            driver: None,
            startup: ("OPENING ARCHIVE", 0, 0),
            ready: false,
            capture_only,
        }
    }

    pub fn source_progress(&mut self, next: SourceProgress) {
        self.sources = Some(next);
    }

    pub fn driver_progress(
        &mut self,
        ready: usize,
        accepted: usize,
        receiving: bool,
        backpressured: bool,
    ) {
        self.driver = Some(DriverProgress {
            ready,
            accepted,
            receiving,
            backpressured,
        });
    }
}
