//! One private, bounded causal capture; never an execution or completion proof.
use std::{
    fmt::Arguments,
    fs::OpenOptions,
    io::{BufWriter, Write},
    os::unix::fs::OpenOptionsExt,
    path::PathBuf,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU8, AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

const ARMED: u8 = 0;
const ACTIVE: u8 = 1;
const DRAINING: u8 = 2;
const CLOSED: u8 = 3;
const FRAMES: u64 = 8;
const CAP: Duration = Duration::from_secs(2);
const RECORDS: usize = 262144;
mod whole;

// Poll off the submit path. A probe phase grants budget, not GPU completion.
struct ProbePhase {
    path: Option<PathBuf>,
    generation: AtomicU64,
}

impl ProbePhase {
    fn new() -> Self {
        let path = std::env::var_os("ZELDA_NVN_PROBE_PHASE_FILE").map(PathBuf::from);
        let generation = AtomicU64::new(u64::from(path.is_none()));
        Self { path, generation }
    }

    fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }

    fn poll(&self, last: &mut Instant) {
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
            eprintln!("nvn.probe_phase phase={value} monotonic_ns={}", now_ns());
        }
    }
}

struct Control {
    first: Option<Instant>,
    guest_window: u64,
    guest_frame: u64,
    window: u64,
    last_frame: u64,
    frames: u64,
}
struct Trace {
    path: PathBuf,
    trigger: Option<PathBuf>,
    whole: Option<Duration>,
    whole_on_trigger: bool,
    focus: whole::Focus,
    selected_guests: [Option<u64>; 2],
    probe_phase: ProbePhase,
    state: AtomicU8,
    control: Mutex<Control>,
    sender: OnceLock<mpsc::SyncSender<String>>,
    dropped: AtomicU64,
    pending_gpu: AtomicU64,
    ids: AtomicU64,
    records: AtomicU64,
}

fn trace() -> Option<&'static Trace> {
    static TRACE: OnceLock<Option<Trace>> = OnceLock::new();
    TRACE.get_or_init(|| {
        let path = std::env::var_os("ZELDA_FRAME_CAUSAL_TRACE")?;
        let trigger = std::env::var_os("ZELDA_FRAME_CAUSAL_TRIGGER").map(PathBuf::from);
        let whole = match whole::duration() {
            Ok(whole) => whole,
            Err(error) => { eprintln!("frame.causal FAILED {error}"); return None; }
        };
        let whole_on_trigger = match whole::on_trigger(whole, trigger.as_deref()) {
            Ok(enabled) => enabled,
            Err(error) => { eprintln!("frame.causal FAILED {error}"); return None; }
        };
        let selected_guests = match whole::selected_guests(whole) {
            Ok(guests) => guests,
            Err(error) => { eprintln!("frame.causal FAILED {error}"); return None; }
        };
        let focus = match whole::Focus::new(whole, whole_on_trigger) {
            Ok(focus) => focus,
            Err(error) => { eprintln!("frame.causal FAILED {error}"); return None; }
        };
        eprintln!("frame.causal armed path={path:?} trigger={trigger:?} whole_seconds={whole:?} whole_on_trigger={whole_on_trigger} texture_lead_seconds={} default_after_first_present_s=10 frames={FRAMES} bounded_collection_cap_s=2; whole mode starts first present unless explicitly on-trigger and filters per-SVC events; private opt-in timing capture, no added waits", focus.lead_seconds());
        Some(Trace {
            path: path.into(), trigger, whole, whole_on_trigger, focus, selected_guests, state: AtomicU8::new(ARMED),
            probe_phase: ProbePhase::new(),
            control: Mutex::new(Control { first: None, guest_window: 0, guest_frame: 0, window: 0, last_frame: 0, frames: 0 }),
            sender: OnceLock::new(),
            dropped: AtomicU64::new(0), pending_gpu: AtomicU64::new(0), ids: AtomicU64::new(1), records: AtomicU64::new(0),
        })
    }).as_ref()
}

/// Same Linux CLOCK_MONOTONIC domain requested by the Vulkan calibration hook.
pub fn now_ns() -> u64 {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) } != 0 {
        static FAILED: std::sync::Once = std::sync::Once::new();
        FAILED.call_once(|| eprintln!("frame.causal FAILED clock_gettime: {} ; zero CPU timestamps are missing, not measurements", std::io::Error::last_os_error()));
        return 0;
    }
    (time.tv_sec as u64)
        .saturating_mul(1_000_000_000)
        .saturating_add(time.tv_nsec as u64)
}

/// An armed capture may need to track owner history before event collection.
pub fn configured() -> bool {
    trace().is_some()
}

pub fn active() -> bool {
    trace().is_some_and(|trace| trace.state.load(Ordering::Acquire) == ACTIVE)
}

pub fn native_probe_generation() -> u64 {
    trace()
        .filter(|trace| trace.state.load(Ordering::Acquire) == ACTIVE)
        .map_or(0, |trace| trace.probe_phase.generation())
}

/// Check the event filter before gathering costly diagnostic details. Sending
/// still rechecks capture state, so this observation never keeps a capture open.
pub fn event_enabled(kind: &'static str) -> bool {
    trace().is_some_and(|trace| {
        trace.state.load(Ordering::Acquire) == ACTIVE
            && if kind.starts_with("texture_") {
                trace.whole.is_some() && trace.focus.narrow() && trace.focus.event(kind)
            } else {
                trace.whole.is_none() || trace.focus.event(kind)
            }
    })
}

/// Opt into the detailed scheduling edges of a selected guest worker.
pub fn selected_guest_active(guest: u64) -> bool {
    trace().is_some_and(|t| {
        t.selected_guests.contains(&Some(guest))
            && t.state.load(Ordering::Acquire) == ACTIVE
            && !t.focus.narrow()
    })
}

pub fn selected_guest_capture_active() -> bool {
    trace().is_some_and(|t| {
        t.selected_guests[0].is_some()
            && t.state.load(Ordering::Acquire) == ACTIVE
            && !t.focus.narrow()
    })
}

pub fn guest_event_enabled(kind: &'static str, guest: u64) -> bool {
    selected_guest_active(guest) || event_enabled(kind)
}

pub fn guest_event(kind: &'static str, guest: u64, detail: Arguments<'_>) {
    if selected_guest_active(guest) {
        event(
            "guest_release_edge",
            format_args!("edge={kind} guest={guest} {detail}"),
        );
    } else {
        event(kind, format_args!("guest={guest} {detail}"));
    }
}

/// Current native worker CPU time; None is a missing observation, not zero work.
pub fn thread_cpu_ns() -> Option<u64> {
    crate::os::clock_ns(libc::CLOCK_THREAD_CPUTIME_ID).ok()
}

fn send(trace: &Trace, kind: &str, detail: Arguments<'_>, tail: bool) {
    if trace.whole.is_some() && !trace.focus.event(kind) {
        return;
    }
    let state = trace.state.load(Ordering::Acquire);
    if state != ACTIVE && !(tail && state == DRAINING) {
        return;
    }
    let limit = if trace.whole.is_some() {
        2_000_000
    } else {
        RECORDS as u64
    };
    if trace.records.fetch_add(1, Ordering::Relaxed) >= limit {
        trace.dropped.fetch_add(1, Ordering::Relaxed);
        return;
    }
    let mut detail = detail.to_string().replace('\n', "\\n").replace('\t', "\\t");
    if detail.len() > 4096 {
        let mut end = 4096;
        while !detail.is_char_boundary(end) {
            end -= 1;
        }
        detail.truncate(end);
        detail.push_str(" [detail_truncated]");
    }
    let line = format!(
        "{}\t{}\t{}\t{}\n",
        now_ns(),
        unsafe { libc::syscall(libc::SYS_gettid) },
        kind,
        detail
    );
    if trace
        .sender
        .get()
        .is_none_or(|sender| sender.try_send(line).is_err())
    {
        trace.dropped.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn event(kind: &'static str, detail: Arguments<'_>) {
    if let Some(trace) = trace() {
        send(trace, kind, detail, false);
    }
}
pub fn tail(kind: &'static str, detail: Arguments<'_>) {
    if let Some(trace) = trace() {
        send(trace, kind, detail, true);
    }
}

pub struct Span {
    id: u64,
    kind: &'static str,
}
impl Span {
    pub fn begin(kind: &'static str, detail: Arguments<'_>) -> Self {
        let id = trace()
            .filter(|t| {
                t.state.load(Ordering::Acquire) == ACTIVE
                    && (t.whole.is_none() || t.focus.span(kind))
            })
            .map_or(0, |t| t.ids.fetch_add(1, Ordering::Relaxed));
        if id != 0 {
            event("span_begin", format_args!("id={id} kind={kind} {detail}"));
        }
        Self { id, kind }
    }
}
impl Drop for Span {
    fn drop(&mut self) {
        if self.id != 0 {
            tail(
                "span_end",
                format_args!("id={} kind={}", self.id, self.kind),
            );
        }
    }
}

pub fn gpu_pending() -> bool {
    let Some(trace) = trace() else { return false };
    if trace.whole.is_some() && trace.focus.narrow() {
        return false;
    }
    let Ok(_control) = trace.control.lock() else {
        return false;
    };
    if trace.state.load(Ordering::Acquire) != ACTIVE {
        return false;
    }
    trace.pending_gpu.fetch_add(1, Ordering::Relaxed);
    true
}
pub fn gpu_done(detail: Arguments<'_>) {
    if let Some(trace) = trace() {
        send(trace, "gpu_result", detail, true);
        trace.pending_gpu.fetch_sub(1, Ordering::Release);
    }
}

/// Keep only real host stalls over 100 us; preserve both endpoints, not a sample.
pub struct Interval {
    started: u64,
    kind: &'static str,
    detail: String,
}
impl Interval {
    pub fn begin(kind: &'static str, detail: Arguments<'_>) -> Self {
        if trace().is_some_and(|t| t.whole.is_none() && t.state.load(Ordering::Acquire) == ACTIVE) {
            Self {
                started: now_ns(),
                kind,
                detail: detail.to_string(),
            }
        } else {
            Self {
                started: 0,
                kind,
                detail: String::new(),
            }
        }
    }
}
impl Drop for Interval {
    fn drop(&mut self) {
        if self.started == 0 {
            return;
        }
        let end = now_ns();
        if end.saturating_sub(self.started) >= 100_000 {
            tail(
                "host_interval",
                format_args!(
                    "kind={} begin_ns={} end_ns={end} {}",
                    self.kind, self.started, self.detail
                ),
            );
        }
    }
}

/// Fault-checked guest present completion, independent of host image availability.
/// This ordinal is diagnostic only; it advances no guest or displayed counter.
pub fn guest_presented(
    window: u64,
    host_frame: u64,
    source: u64,
    displayed: bool,
    ticket: Option<u64>,
) {
    let Some(trace) = trace() else { return };
    if trace.state.load(Ordering::Acquire) == CLOSED {
        return;
    }
    let completed_ns = now_ns();
    let Ok(mut control) = trace.control.lock() else {
        return;
    };
    if control.guest_window != window {
        control.guest_window = window;
        if trace.whole.is_none() {
            control.guest_frame = 0;
        }
    }
    control.guest_frame += 1;
    let frame = control.guest_frame;
    let first = *control.first.get_or_insert_with(Instant::now);
    match trace.state.load(Ordering::Acquire) {
        ARMED
            if (trace.whole.is_some() && !trace.whole_on_trigger)
                || trace.trigger.as_ref().map_or_else(
                    || first.elapsed() >= Duration::from_secs(10),
                    |trigger| trigger.is_file(),
                ) =>
        {
            let capacity = if trace.whole.is_some() { 8192 } else { RECORDS };
            let (sender, receiver) = mpsc::sync_channel(capacity);
            if trace.sender.set(sender).is_err() {
                eprintln!("frame.causal FAILED capture activated twice");
                trace.state.store(CLOSED, Ordering::Release);
                return;
            }
            control.window = window;
            control.last_frame = frame;
            trace.state.store(ACTIVE, Ordering::Release);
            let started = Instant::now();
            if let Err(error) = std::thread::Builder::new()
                .name("frame-trace".into())
                .spawn(move || writer(trace, receiver, started))
            {
                eprintln!("frame.causal FAILED writer: {error}");
                trace.state.store(CLOSED, Ordering::Release);
                return;
            }
            drop(control);
            let requested_frames = if trace.whole.is_some() { 0 } else { FRAMES };
            event(
                "capture_start",
                format_args!(
                    "window={window} boundary_frame={frame} host_frame={host_frame} source={source} displayed={displayed} scope=guest completed_ns={completed_ns} requested_frames={requested_frames} whole_on_trigger={} texture_lead_seconds={} missing_edges=preexisting_jobs_before_capture",
                    trace.whole_on_trigger,
                    trace.focus.lead_seconds()
                ),
            );
        }
        ACTIVE => {
            let same = trace.whole.is_some() || control.window == window;
            let consecutive = same && frame == control.last_frame + 1;
            if same {
                control.last_frame = frame;
                control.frames += 1;
            }
            let count = control.frames;
            drop(control);
            event(
                "guest_present_publication",
                format_args!(
                    "window={window} frame={frame} host_frame={host_frame} source={source} ticket={ticket:?} displayed={displayed}"
                ),
            );
            event(
                "guest_present_complete",
                format_args!(
                    "window={window} frame={frame} host_frame={host_frame} source={source} displayed={displayed} scope=guest completed_ns={completed_ns} count={count} consecutive={consecutive}"
                ),
            );
            if trace.whole.is_none() && (count >= FRAMES || !consecutive) {
                trace.state.store(DRAINING, Ordering::Release);
            }
        }
        _ => {}
    }
}

fn writer(trace: &Trace, receiver: mpsc::Receiver<String>, started: Instant) {
    let file = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&trace.path)
    {
        Ok(file) => file,
        Err(error) => {
            eprintln!("frame.causal FAILED path={:?}: {error}", trace.path);
            trace.state.store(CLOSED, Ordering::Release);
            return;
        }
    };
    let mut file = BufWriter::new(file);
    let mut drain = None;
    let mut phase_poll = started;
    let result = (|| -> std::io::Result<()> {
        let cap = trace.whole.unwrap_or(CAP);
        let frame_limit = if trace.whole.is_some() { 0 } else { FRAMES };
        let record_limit = if trace.whole.is_some() {
            2_000_000
        } else {
            RECORDS
        };
        writeln!(
            file,
            "# frame-causal-v2 scope=guest_present_completion host_display_separate=true cpu_clock=CLOCK_MONOTONIC gpu_ticks=calibrated_DEVICE frames={frame_limit} whole_run={} whole_on_trigger={} texture_lineage={} selected_guest={:?} selected_guest_peer={:?} texture_lead_seconds={} collection_cap_ns={} records_limit={record_limit} tail_min_ns=20000000 gpu_envelopes_include_dependencies_not_busy_time=true span_end_is_scope_exit_not_success=true",
            trace.whole.is_some(),
            trace.whole_on_trigger,
            trace.whole.is_some() && whole::texture_lineage(),
            trace.selected_guests[0],
            trace.selected_guests[1],
            trace.focus.lead_seconds(),
            cap.as_nanos()
        )?;
        loop {
            trace.focus.widen(started, &mut file)?;
            trace.probe_phase.poll(&mut phase_poll);
            let control = trace.control.lock().unwrap_or_else(|p| p.into_inner());
            if trace.state.load(Ordering::Acquire) == ACTIVE && started.elapsed() >= cap {
                trace.state.store(DRAINING, Ordering::Release);
            }
            if trace.state.load(Ordering::Acquire) == DRAINING {
                let since = drain.get_or_insert_with(Instant::now);
                if (trace.pending_gpu.load(Ordering::Acquire) == 0
                    && since.elapsed() >= Duration::from_millis(20))
                    || since.elapsed() >= CAP
                {
                    trace.state.store(CLOSED, Ordering::Release);
                    break;
                }
            }
            drop(control);
            match receiver.recv_timeout(Duration::from_millis(5)) {
                Ok(line) => file.write_all(line.as_bytes())?,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        while let Ok(line) = receiver.try_recv() {
            file.write_all(line.as_bytes())?;
        }
        let frames = trace
            .control
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .frames;
        writeln!(
            file,
            "# capture_end frames={} dropped={} missing_gpu_results={} collection_cap_reached={} ; missing or truncated edges must not be inferred",
            frames,
            trace.dropped.load(Ordering::Relaxed),
            trace.pending_gpu.load(Ordering::Acquire),
            started.elapsed() >= cap
        )?;
        file.flush()
    })();
    trace.state.store(CLOSED, Ordering::Release);
    match result {
        Ok(()) => eprintln!(
            "frame.causal saved path={:?} dropped={} missing_gpu_results={}",
            trace.path,
            trace.dropped.load(Ordering::Relaxed),
            trace.pending_gpu.load(Ordering::Acquire)
        ),
        Err(error) => eprintln!("frame.causal FAILED path={:?}: {error}", trace.path),
    }
}
