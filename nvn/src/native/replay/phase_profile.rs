//! Opt-in CPU replay phase capture; wall durations include real waits and nest.
//! No GPU queries, forced completion, resource reads or guest-state changes.
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
mod progress;
pub(in crate::native) use progress::{observe_present, observe_signal, observe_wait, snapshot_due};

const LIMIT: u32 = 64;
const MIN_US: u128 = 1000;
const WINDOW_MS: u128 = 5000;

struct Record {
    total_us: u128,
    elapsed_ms: u128,
    wall_ns: u128,
    resource: Option<(u64, u64)>,
    parts: Vec<(&'static str, u128)>,
}

#[derive(Default)]
struct Bucket {
    window: u128,
    emitted: u32,
    peak: Option<Record>,
    summary: Option<Summary>,
}

#[derive(Default)]
struct Summary {
    calls: u64,
    total_us: u128,
    first_ms: u128,
    last_ms: u128,
    phases: HashMap<&'static str, u128>,
}

struct Capture {
    started: Instant,
    after: Duration,
    enabled: bool,
    buckets: Mutex<HashMap<&'static str, Bucket>>,
    chronology: Mutex<progress::Chronology>,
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
            eprintln!("nvn.replay_cpu armed after_ms={after_ms} epoch=native-renderer-open windows_per_kind={LIMIT} window_ms={WINDOW_MS} min_us={MIN_US} selection=peak_per_kind_window native_and_image_consumer_summary=all_calls emit=next_window host_wall_includes_waits=true nested_not_additive=true");
        }
        Capture {
            started: Instant::now(),
            after: Duration::from_millis(after_ms),
            enabled,
            buckets: Mutex::new(HashMap::new()),
            chronology: Default::default(),
        }
    });
}

pub(in crate::native) struct Span {
    capture: Option<&'static Capture>,
    kind: &'static str,
    phase: &'static str,
    started: Option<Instant>,
    last: Option<Instant>,
    parts: Vec<(&'static str, u128)>,
    resource: Option<(u64, u64)>,
}

impl Span {
    pub(in crate::native) fn begin(kind: &'static str, phase: &'static str) -> Self {
        let capture = CAPTURE
            .get()
            .filter(|c| c.enabled && c.started.elapsed() >= c.after);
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

    pub(in crate::native) fn resource(&mut self, serial: u64, bytes: u64) {
        self.resource = Some((serial, bytes));
    }

    pub(in crate::native) fn advance(&mut self, phase: &'static str) {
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
        let aggregate = matches!(
            self.kind,
            "native-draw"
                | "native-stage"
                | "texture-view"
                | "image-consumer"
                | "image-consumer-batch"
                | "image-device-batch"
                | "completion-prefix"
                | "replay-job"
                | "compute"
                | "canonical-access"
                | "cpu-input-acquire"
                | "cpu-input-capture"
                | "cpu-input-renewal-source"
                | "buffer-publication"
        );
        if total_us < MIN_US && !aggregate {
            return;
        }
        self.advance("end");
        let elapsed_ms = capture.started.elapsed().as_millis();
        let window = (elapsed_ms - capture.after.as_millis()) / WINDOW_MS;
        let wall_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let Ok(mut buckets) = capture.buckets.lock() else {
            return;
        };
        let bucket = buckets.entry(self.kind).or_default();
        let (completed, summary) = if bucket.window != window {
            bucket.window = window;
            (bucket.peak.take(), bucket.summary.take())
        } else {
            (None, None)
        };
        let sample = bucket.emitted + 1;
        if completed.is_some() || summary.is_some() {
            bucket.emitted += 1;
        }
        if aggregate && bucket.emitted < LIMIT {
            let summary = bucket.summary.get_or_insert_with(Summary::default);
            if summary.calls == 0 {
                summary.first_ms = elapsed_ms;
            }
            summary.calls += 1;
            summary.total_us += total_us;
            summary.last_ms = elapsed_ms;
            for &(phase, us) in &self.parts {
                *summary.phases.entry(phase).or_default() += us;
            }
        }
        if total_us >= MIN_US
            && bucket.emitted < LIMIT
            && bucket.peak.as_ref().is_none_or(|r| r.total_us < total_us)
        {
            bucket.peak = Some(Record {
                total_us,
                elapsed_ms,
                wall_ns,
                resource: self.resource,
                parts: std::mem::take(&mut self.parts),
            });
        }
        drop(buckets);
        if let Some(summary) = summary {
            let mut phases: Vec<_> = summary.phases.into_iter().collect();
            phases.sort_unstable_by_key(|&(name, _)| name);
            let phases = phases
                .iter()
                .map(|(name, us)| format!("{name}:{us}"))
                .collect::<Vec<_>>()
                .join(",");
            eprintln!(
                "nvn.replay_cpu summary={sample} kind={} calls={} total_wall_us={} first_elapsed_ms={} last_elapsed_ms={} emit_wall_ns={} phases_wall_us={phases} nested_not_additive=true",
                self.kind,
                summary.calls,
                summary.total_us,
                summary.first_ms,
                summary.last_ms,
                wall_ns
            );
        }
        if let Some(record) = completed {
            let phases = record
                .parts
                .iter()
                .map(|(name, us)| format!("{name}:{us}"))
                .collect::<Vec<_>>()
                .join(",");
            eprintln!(
                "nvn.replay_cpu sample={sample} kind={} total_us={} elapsed_ms={} wall_ns={} resource={:?} phases_us={phases}",
                self.kind, record.total_us, record.elapsed_ms, record.wall_ns, record.resource
            );
        }
    }
}
