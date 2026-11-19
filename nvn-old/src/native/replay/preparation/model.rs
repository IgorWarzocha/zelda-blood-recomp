//! Independent preparation units. Driver submissions grow while sources arrive.
use std::time::Instant;

#[derive(Clone, Default)]
pub(in crate::native::replay) struct SourceProgress {
    pub examined: usize,
    pub total: usize,
    pub typed_done: usize,
    pub typed_total: usize,
    pub active: usize,
    pub jobs: Option<std::sync::Arc<super::jobs::Jobs>>,
}

#[derive(Clone, Default)]
pub(in crate::native::replay) struct HybridProgress {
    pub local: SourceProgress,
    pub remote_done: usize,
    pub remote_total: usize,
}

#[derive(Clone, Copy)]
pub(in crate::native::replay) struct RemoteProgress {
    pub phase: &'static str,
    pub cpu_limit: u8,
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
    pub hybrid: Option<HybridProgress>,
    pub remote_requested: bool,
    pub remote: Option<RemoteProgress>,
    pub cpu_limit: Option<u8>,
    pub driver: Option<DriverProgress>,
    pub graphics: Option<std::sync::Arc<super::jobs::Jobs>>,
    pub driver_jobs: Option<vk::NativePreparationProgress>,
    pub startup: (&'static str, usize, usize),
    pub startup_active: bool,
    pub ready: bool,
    pub capture_only: bool,
}

impl Model {
    pub fn new(capture_only: bool) -> Self {
        Self {
            started: Instant::now(),
            sources: None,
            hybrid: None,
            remote_requested: false,
            remote: None,
            cpu_limit: None,
            driver: None,
            graphics: None,
            driver_jobs: None,
            startup: ("OPENING ARCHIVE", 0, 0),
            startup_active: true,
            ready: false,
            capture_only,
        }
    }

    pub fn startup_progress(&mut self, phase: &'static str, done: usize, total: usize) {
        self.startup = (phase, done, total);
        self.startup_active = true;
        self.ready = matches!(phase, "READY" | "CAPTURE ACTIVE");
    }

    pub fn source_progress(&mut self, next: SourceProgress) {
        self.startup_active = false;
        self.startup = (
            "CPU ARTIFACT / DRIVER PREPARATION",
            next.examined + next.typed_done,
            next.total + next.typed_total,
        );
        self.sources = Some(next);
    }

    pub fn hybrid_progress(&mut self, next: HybridProgress) {
        self.startup_active = false;
        self.startup = ("SHARED CPU / LOCAL GRAPHICS / DRIVER", 0, 0);
        self.hybrid = Some(next);
    }

    pub fn driver_progress(
        &mut self,
        ready: usize,
        accepted: usize,
        receiving: bool,
        backpressured: bool,
    ) {
        self.startup_active = false;
        self.driver = Some(DriverProgress {
            ready,
            accepted,
            receiving,
            backpressured,
        });
    }
}
