//! Optional private, non-invasive program and executable-use receipts.
use std::{
    collections::HashSet,
    fs::{File, OpenOptions},
    io::Write,
    os::unix::fs::OpenOptionsExt,
    sync::{Mutex, OnceLock},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

struct Recorder {
    file: File,
    start: Instant,
    bucket: u64,
    used: HashSet<(&'static str, u64)>,
    catalog_bucket: Option<u64>,
    failed: bool,
}

fn recorder() -> Option<&'static Mutex<Recorder>> {
    static RECORDER: OnceLock<Option<Mutex<Recorder>>> = OnceLock::new();
    RECORDER.get_or_init(|| {
        let path = std::env::var_os("ZELDA_NATIVE_LIFECYCLE_PATH")?;
        let result = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path);
        let mut file = match result {
            Ok(file) => file,
            Err(error) => {
                eprintln!("nvn.lifecycle: cannot create {path:?}: {error}; capture unavailable");
                return None;
            }
        };
        let wall = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_micros();
        if let Err(error) = writeln!(file, "nvn-lifecycle-v1 wall_start_us={wall} clock=monotonic use_bucket_ms=1000 pso_id=run_local uses=recorded_not_completed") {
            eprintln!("nvn.lifecycle: header failed: {error}; capture unavailable");
            return None;
        }
        Some(Mutex::new(Recorder { file, start: Instant::now(), bucket: 0, used: HashSet::new(), catalog_bucket: None, failed: false }))
    }).as_ref()
}

pub(super) fn catalog(ids: impl FnOnce() -> Vec<u64>) {
    let Some(lock) = recorder() else { return };
    let Ok(mut state) = lock.lock() else { return };
    if state.failed {
        return;
    }
    let elapsed = state.start.elapsed().as_micros();
    let bucket = (elapsed / 10_000_000) as u64;
    if state.catalog_bucket == Some(bucket) {
        return;
    }
    state.catalog_bucket = Some(bucket);
    if let Err(error) = writeln!(
        state.file,
        "t_us={elapsed} catalog=executor_pso retained_ids={:?}",
        ids()
    ) {
        state.failed = true;
        eprintln!("nvn.lifecycle: write failed: {error}; capture incomplete");
    }
}

pub(super) fn enabled() -> bool {
    recorder().is_some()
}

pub(super) fn event(message: impl FnOnce() -> String) {
    let Some(lock) = recorder() else { return };
    let Ok(mut state) = lock.lock() else { return };
    if state.failed {
        return;
    }
    let elapsed = state.start.elapsed().as_micros();
    if let Err(error) = writeln!(state.file, "t_us={elapsed} {}", message()) {
        state.failed = true;
        eprintln!("nvn.lifecycle: write failed: {error}; capture incomplete");
    }
}

pub(super) fn used(kind: &'static str, id: u64, details: impl FnOnce() -> String) {
    let Some(lock) = recorder() else { return };
    let Ok(mut state) = lock.lock() else { return };
    if state.failed {
        return;
    }
    let elapsed = state.start.elapsed().as_micros();
    let bucket = (elapsed / 1_000_000) as u64;
    if bucket != state.bucket {
        state.bucket = bucket;
        state.used.clear();
    }
    if state.used.insert((kind, id)) {
        if let Err(error) = writeln!(
            state.file,
            "t_us={elapsed} use={kind} pso={id} {}",
            details()
        ) {
            state.failed = true;
            eprintln!("nvn.lifecycle: write failed: {error}; capture incomplete");
        }
    }
}
