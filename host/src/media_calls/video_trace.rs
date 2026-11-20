//! Private, phase-bounded NV12 lineage. Recent footprints select diagnostics
//! only; the trace retains exact rows and never grants GPU ownership.
use std::collections::VecDeque;
use std::ops::Range;
use std::sync::{
    LazyLock, Mutex,
    atomic::{AtomicUsize, Ordering},
};

static PHASED: LazyLock<bool> =
    LazyLock::new(|| std::env::var_os("ZELDA_NVN_PROBE_PHASE_FILE").is_some());
static RECENT: Mutex<VecDeque<[Range<u64>; 2]>> = Mutex::new(VecDeque::new());
static SEED_ROWS: AtomicUsize = AtomicUsize::new(0);

pub(super) fn active() -> bool {
    *PHASED && platform::frame_trace::native_probe_generation() == 1
}

pub(super) fn remember(a: &[u64], y: (usize, usize), uv: (usize, usize)) {
    let envelope = |base: u64, pitch: u64, (bytes, rows): (usize, usize)| {
        let end = (rows as u64)
            .checked_sub(1)?
            .checked_mul(pitch)?
            .checked_add(bytes as u64)?
            .checked_add(base)?;
        Some(base..end)
    };
    let Some(y) = envelope(a[6], a[7], y) else {
        return;
    };
    let Some(uv) = envelope(a[9], a[10], uv) else {
        return;
    };
    if let Ok(mut recent) = RECENT.lock() {
        let footprint = [y, uv];
        if let Some(index) = recent.iter().position(|p| p == &footprint) {
            recent.remove(index);
        } else if recent.len() == 16 {
            recent.pop_front();
        }
        recent.push_back(footprint);
    }
}

pub(crate) fn seeds(batch: u64, ranges: impl Iterator<Item = (u64, u64, u64)>) {
    const LIMIT: usize = 512;
    if !active() || SEED_ROWS.load(Ordering::Relaxed) >= LIMIT {
        return;
    }
    let Ok(recent) = RECENT.lock() else {
        return;
    };
    for (cpu, raw, bytes) in ranges {
        if !recent
            .iter()
            .flatten()
            .any(|p| p.start < cpu + bytes && cpu < p.end)
        {
            continue;
        }
        let Ok(row) = SEED_ROWS.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
            (n < LIMIT).then_some(n + 1)
        }) else {
            break;
        };
        platform::frame_trace::event(
            "nvn_video_seed",
            format_args!(
                "phase=1 row={} batch={batch} guest={cpu:#x} raw={raw:#x} bytes={bytes}",
                row + 1
            ),
        );
    }
}
