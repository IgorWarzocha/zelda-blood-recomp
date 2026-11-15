//! Gameplay-only allocation; startup and offline preparation do not use it.
use std::sync::{
    OnceLock,
    atomic::{AtomicUsize, Ordering},
};
use std::time::Instant;

pub(super) fn workers() -> Result<usize, String> {
    static WORKERS: OnceLock<Result<usize, String>> = OnceLock::new();
    WORKERS.get_or_init(|| {
        let workers = match std::env::var("ZELDA_LIVE_SHADER_WORKERS") {
            Err(std::env::VarError::NotPresent) => std::thread::available_parallelism()
                .map_or_else(|error| { eprintln!("nvn: live CPU capacity unknown={error}; single-lane fallback"); 1 }, usize::from).min(16),
            Ok(value) => value.parse::<usize>().ok().filter(|n| (1..=32).contains(n))
                .ok_or("ZELDA_LIVE_SHADER_WORKERS must be 1..32")?,
            Err(_) => return Err("ZELDA_LIVE_SHADER_WORKERS must be 1..32".into()),
        };
        eprintln!("nvn: live shader allocation ceiling={workers} cpu_unfinished_limit={workers} driver_required=1 driver_prediction_capacity={} driver_admission=adaptive-cohorts-start-one memory=whole-call-envelopes cpu=existing-aggregate-envelope; explicit ZELDA_LIVE_SHADER_WORKERS=4/8/16 selects a ceiling, not proven busy jobs", workers - 1);
        Ok(workers)
    }).clone()
}

static STARTED: OnceLock<Instant> = OnceLock::new();
static RUNNING: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);
static RETURNED: AtomicUsize = AtomicUsize::new(0);
static FAILED: AtomicUsize = AtomicUsize::new(0);
static CREDIT_WAIT: AtomicUsize = AtomicUsize::new(0);

pub(super) fn driver_started() {
    STARTED.get_or_init(Instant::now);
    let active = RUNNING.fetch_add(1, Ordering::AcqRel) + 1;
    PEAK.fetch_max(active, Ordering::AcqRel);
}

pub(super) fn driver_returned(success: bool) {
    RUNNING.fetch_sub(1, Ordering::AcqRel);
    RETURNED.fetch_add(1, Ordering::AcqRel);
    if !success {
        FAILED.fetch_add(1, Ordering::AcqRel);
    }
    let rss = platform::memory::resident_bytes();
    eprintln!(
        "nvn: live driver activity running={} peak_running={} returned={} failed={} credit_wait_jobs={} elapsed_ms={} rss_bytes={rss:?}; admitted host calls only, not installed PSOs or GPU progress",
        RUNNING.load(Ordering::Acquire),
        PEAK.load(Ordering::Acquire),
        RETURNED.load(Ordering::Acquire),
        FAILED.load(Ordering::Acquire),
        CREDIT_WAIT.load(Ordering::Acquire),
        STARTED.get().map_or(0, |start| start.elapsed().as_millis())
    );
}

pub(super) fn driver_credit_wait() {
    CREDIT_WAIT.fetch_add(1, Ordering::AcqRel);
}
