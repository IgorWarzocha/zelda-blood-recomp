//! A controller can grant three independent native-probe budgets during one
//! trace. Poll off the submit path; changing phase never releases GPU queries.
use std::{
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

pub(super) struct Phase {
    path: Option<PathBuf>,
    generation: AtomicU64,
}

impl Phase {
    pub(super) fn new() -> Self {
        let path = std::env::var_os("ZELDA_NVN_PROBE_PHASE_FILE").map(PathBuf::from);
        let generation = AtomicU64::new(u64::from(path.is_none()));
        Self { path, generation }
    }

    pub(super) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    pub(super) fn poll(&self, last: &mut Instant) {
        let Some(path) = &self.path else { return };
        if last.elapsed() < Duration::from_millis(50) {
            return;
        }
        *last = Instant::now();
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        let Ok(value @ 1..=3) = text.trim().parse::<u64>() else {
            return;
        };
        // A repeated or stale marker cannot replenish a spent generation.
        if value > self.generation() {
            self.generation.store(value, Ordering::Relaxed);
            eprintln!(
                "nvn.probe_phase phase={value} monotonic_ns={}",
                super::now_ns()
            );
        }
    }
}
