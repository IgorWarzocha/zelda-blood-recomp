//! Opt-in CPU replay phase capture; wall durations include real waits and nest.
//! No GPU queries, forced completion, resource reads or guest-state changes.
use std::sync::{
    OnceLock,
    atomic::{AtomicU32, Ordering},
};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const LIMIT: u32 = 64;
const MIN_US: u128 = 1000;

struct Capture {
    started: Instant,
    after: Duration,
    enabled: bool,
    emitted: AtomicU32,
}

static CAPTURE: OnceLock<Capture> = OnceLock::new();

pub(super) fn initialize() {
    CAPTURE.get_or_init(|| {
        let mut enabled = std::env::var("ZELDA_REPLAY_PHASE_PROFILE").as_deref() == Ok("1");
        let after_ms = match std::env::var_os("ZELDA_REPLAY_PHASE_AFTER_MS") {
            None => 0,
            Some(value) => match value.to_str().and_then(|v| v.parse::<u64>().ok()) {
                Some(ms) => ms,
                None => {
                    eprintln!("nvn.replay_cpu disabled: AFTER_MS must be unsigned milliseconds");
                    enabled = false;
                    0
                }
            },
        };
        if enabled {
            eprintln!("nvn.replay_cpu armed after_ms={after_ms} epoch=native-renderer-open limit={LIMIT} min_us={MIN_US} host_wall_includes_waits=true nested_not_additive=true");
        }
        Capture {
            started: Instant::now(),
            after: Duration::from_millis(after_ms),
            enabled,
            emitted: AtomicU32::new(0),
        }
    });
}

pub(super) struct Span {
    capture: Option<&'static Capture>,
    kind: &'static str,
    phase: &'static str,
    started: Option<Instant>,
    last: Option<Instant>,
    parts: Vec<(&'static str, u128)>,
    resource: Option<(u64, u64)>,
}

impl Span {
    pub(super) fn begin(kind: &'static str, phase: &'static str) -> Self {
        let capture = CAPTURE.get().filter(|c| {
            c.enabled && c.started.elapsed() >= c.after && c.emitted.load(Ordering::Relaxed) < LIMIT
        });
        let started = capture.map(|_| Instant::now());
        Self {
            capture,
            kind,
            phase,
            started,
            last: started,
            parts: Vec::new(),
            resource: None,
        }
    }

    pub(super) fn resource(&mut self, serial: u64, bytes: u64) {
        self.resource = Some((serial, bytes));
    }

    pub(super) fn advance(&mut self, phase: &'static str) {
        if let Some(last) = &mut self.last {
            let now = Instant::now();
            self.parts
                .push((self.phase, now.duration_since(*last).as_micros()));
            *last = now;
            self.phase = phase;
        }
    }

    pub(super) fn mark(&mut self, failure_phase: &mut &'static str, phase: &'static str) {
        self.advance(phase);
        *failure_phase = phase;
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        let (Some(capture), Some(started)) = (self.capture, self.started) else {
            return;
        };
        let total_us = started.elapsed().as_micros();
        if total_us < MIN_US {
            return;
        }
        self.advance("end");
        let sample = capture.emitted.fetch_add(1, Ordering::Relaxed);
        if sample >= LIMIT {
            return;
        }
        let phases = self
            .parts
            .iter()
            .map(|(name, us)| format!("{name}:{us}"))
            .collect::<Vec<_>>()
            .join(",");
        let wall_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        eprintln!(
            "nvn.replay_cpu sample={} kind={} total_us={total_us} elapsed_ms={} wall_ns={wall_ns} resource={:?} phases_us={phases}",
            sample + 1,
            self.kind,
            capture.started.elapsed().as_millis(),
            self.resource
        );
    }
}
