//! Opt-in CPU replay phase capture; wall durations include real waits and nest.
//! No GPU queries, forced completion, resource reads or guest-state changes.
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
mod causal;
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
    first_present: OnceLock<Instant>,
    after_present: bool,
    after: Duration,
    duration: Duration,
    enabled: bool,
    closed: AtomicBool,
    contended: AtomicU64,
    buckets: Mutex<HashMap<&'static str, Bucket>>,
    chronology: Mutex<progress::Chronology>,
}

static CAPTURE: OnceLock<Capture> = OnceLock::new();

/// Shared actual-display epoch; reading it never starts a clock or GPU query.
pub fn first_displayed_present_time() -> Option<Instant> {
    CAPTURE.get()?.first_present.get().copied()
}

pub(in crate::native) fn event_diagnostic_elapsed() -> Option<Duration> {
    let capture = CAPTURE.get().filter(|capture| capture.active())?;
    capture.elapsed()
}

impl Capture {
    fn elapsed(&self) -> Option<Duration> {
        Some(if self.after_present {
            self.first_present.get()?.elapsed()
        } else {
            self.started.elapsed()
        })
    }

    fn active(&self) -> bool {
        if !self.enabled || self.closed.load(Ordering::Relaxed) {
            return false;
        }
        let Some(elapsed) = self.elapsed() else {
            return false;
        };
        if elapsed.saturating_sub(self.after) >= self.duration {
            self.closed.store(true, Ordering::Relaxed);
            return false;
        }
        elapsed >= self.after
    }
}

pub(super) fn initialize() {
    CAPTURE.get_or_init(|| {
        let mut enabled = std::env::var("ZELDA_REPLAY_PHASE_PROFILE").as_deref() == Ok("1");
        let after_present =
            std::env::var("ZELDA_REPLAY_PHASE_AFTER_PRESENT").as_deref() == Ok("1");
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
        let duration_ms = match std::env::var_os("ZELDA_REPLAY_PHASE_DURATION_MS") {
            None => u64::from(LIMIT) * WINDOW_MS as u64,
            Some(value) => match value.to_str().and_then(|v| v.parse::<u64>().ok()) {
                Some(ms) if ms > 0 && ms <= u64::from(LIMIT) * WINDOW_MS as u64 => ms,
                _ => {
                    eprintln!("nvn.replay_cpu disabled: DURATION_MS must be 1..=320000");
                    enabled = false;
                    0
                }
            },
        };
        if enabled {
            let epoch = if after_present { "first-displayed-present" } else { "native-renderer-open" };
            eprintln!("nvn.replay_cpu armed after_ms={after_ms} duration_ms={duration_ms} epoch={epoch} windows_per_kind={LIMIT} window_ms={WINDOW_MS} min_us={MIN_US} selection=peak_per_kind_window selected_kind_summary=all_calls emit=next_window host_wall_includes_waits=true nested_not_additive=true");
        }
        Capture {
            started: Instant::now(),
            first_present: OnceLock::new(),
            after_present,
            after: Duration::from_millis(after_ms),
            duration: Duration::from_millis(duration_ms),
            enabled,
            closed: AtomicBool::new(false),
            contended: AtomicU64::new(0),
            buckets: Mutex::new(HashMap::new()),
            chronology: Default::default(),
        }
    });
}

pub(in crate::native) struct Span {
    causal: Option<causal::Phase>,
    capture: Option<&'static Capture>,
    collecting: bool,
    kind: &'static str,
    phase: &'static str,
    started: Option<Instant>,
    last: Option<Instant>,
    parts: Vec<(&'static str, u128)>,
    resource: Option<(u64, u64)>,
}

impl Span {
    pub(in crate::native) fn begin(kind: &'static str, phase: &'static str) -> Self {
        let capture = CAPTURE.get().filter(|c| c.active());
        let started = capture.map(|_| Instant::now());
        Self {
            causal: causal::Phase::begin(kind, phase),
            capture,
            collecting: capture.is_some(),
            kind,
            phase,
            started,
            last: started,
            parts: Vec::new(),
            resource: None,
        }
    }

    /// The last existing phase gate decision; no extra clock or atomic read.
    pub(in crate::native) fn collecting(&self) -> bool {
        self.collecting
    }

    pub(in crate::native) fn resource(&mut self, serial: u64, bytes: u64) {
        self.resource = Some((serial, bytes));
    }

    pub(in crate::native) fn advance(&mut self, phase: &'static str) {
        if let Some(causal) = &mut self.causal {
            causal.advance(phase, self.resource);
        }
        self.collecting = self.capture.is_some_and(Capture::active);
        if !self.collecting {
            return;
        }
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
        if let Some(causal) = &mut self.causal {
            causal.advance("end", self.resource);
        }
        self.causal = None;
        let (Some(capture), Some(started)) = (self.capture, self.started) else {
            return;
        };
        if !capture.active() {
            return;
        }
        let total_us = started.elapsed().as_micros();
        let aggregate = matches!(
            self.kind,
            "native-draw"
                | "native-graphics-preparation"
                | "native-product-selection"
                | "draw"
                | "native-stage"
                | "native-image-resources"
                | "native-global"
                | "native-input-admission"
                | "native-input-reuse"
                | "image-alias-admission"
                | "image-buffer-producer"
                | "image-buffer-import"
                | "image-buffer-source"
                | "texture-view"
                | "texture-owner-admission"
                | "image-consumer"
                | "image-consumer-batch"
                | "image-device-batch"
                | "completion-prefix"
                | "completion-admission"
                | "runtime-facade"
                | "replay-admission"
                | "replay-job"
                | "replay-loan"
                | "replay-commit"
                | "replay-command"
                | "compute"
                | "canonical-access"
                | "cpu-input-acquire"
                | "cpu-input-capture"
                | "cpu-input-renewal-source"
                | "buffer-publication"
                | "buffer-prologue"
                | "pool-retirement"
        );
        if total_us < MIN_US && !aggregate {
            return;
        }
        self.advance("end");
        let Some(elapsed) = capture.elapsed() else {
            return;
        };
        let elapsed_ms = elapsed.as_millis();
        let window = (elapsed_ms - capture.after.as_millis()) / WINDOW_MS;
        let wall_ns = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let Ok(mut buckets) = capture.buckets.try_lock() else {
            capture.contended.fetch_add(1, Ordering::Relaxed);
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
                "nvn.replay_cpu summary={sample} kind={} calls={} total_wall_us={} first_elapsed_ms={} last_elapsed_ms={} emit_wall_ns={} phases_wall_us={phases} contended_samples={} nested_not_additive=true",
                self.kind,
                summary.calls,
                summary.total_us,
                summary.first_ms,
                summary.last_ms,
                wall_ns,
                capture.contended.load(Ordering::Relaxed)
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
