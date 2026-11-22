//! Sample outer callback costs, not every-call syscall tracing. Condvar spans
//! include OS scheduling and mutex reacquisition, not just guest dependency time.
use compiled_guest::Event;
use std::{
    cell::Cell,
    collections::BTreeMap,
    sync::{LazyLock, Mutex},
    time::Instant,
};

mod nvn_report;

const NAMES: [&str; 8] = [
    "host",
    "svc",
    "spin",
    "ticks",
    "hz",
    "pacga",
    "checkpoint",
    "fiber",
];
const RATE: u64 = 64;
const KEYS: usize = 1024;

#[derive(Clone, Copy, Default)]
struct Local {
    rng: u64,
    eligible: [u64; 8],
    last: Option<(u64, u64)>,
    active: Option<Active>,
    callback_depth: u32,
}

#[derive(Clone, Copy, Default)]
struct Active {
    parked: u64,
    depth: u32,
    nested: u64,
    reentered_guest: bool,
}

thread_local! { static LOCAL: Cell<Local> = Cell::new(Local::default()); }

#[derive(Clone, Copy, Default)]
struct Sum {
    started: u64,
    completed: u64,
    cpu: u64,
    wall: u64,
    parked: u64,
    nested: u64,
    reentrant_cpu: u64,
    reentrant_samples: u64,
}

#[derive(Default)]
struct Totals {
    kinds: [Sum; 8],
    eligible: [u64; 8],
    keys: BTreeMap<(usize, u64), Sum>,
    overflow: u64,
    threads: u64,
    thread_cpu: u64,
    thread_wall: u64,
    clock_errors: u64,
    final_report: bool,
    last_report: u64,
}

static TOTALS: LazyLock<Mutex<Totals>> = LazyLock::new(|| Mutex::new(Totals::default()));

#[repr(C)]
struct Timespec {
    sec: std::ffi::c_long,
    nsec: std::ffi::c_long,
}
unsafe extern "C" {
    fn clock_gettime(clock: i32, out: *mut Timespec) -> i32;
}

fn thread_cpu() -> Option<u64> {
    let mut time = Timespec { sec: 0, nsec: 0 };
    // Linux CLOCK_THREAD_CPUTIME_ID. Only sampled outer callbacks invoke this
    // syscall; Instant uses the monotonic wall clock, never the guest timer.
    if unsafe { clock_gettime(3, &mut time) } != 0 {
        return None;
    }
    Some(time.sec as u64 * 1_000_000_000 + time.nsec as u64)
}

fn key(event: Event) -> (usize, u64) {
    match event {
        Event::HostCall { address } => (0, address),
        Event::Svc { imm, .. } => (1, u64::from(imm)),
        Event::Spin { head } => (2, head),
        Event::Ticks => (3, 0),
        Event::TickHz => (4, 0),
        Event::Pacga { .. } => (5, 0),
        Event::Checkpoint | Event::RecorderCompleted => (6, 0),
        Event::FiberReturned { .. } => (7, 0),
    }
}

fn observation(local: &mut Local, cpu: u64, elapsed: u64, totals: &mut Totals) {
    if let Some((last_cpu, last_wall)) = local.last {
        totals.thread_cpu += cpu.saturating_sub(last_cpu);
        totals.thread_wall += elapsed.saturating_sub(last_wall);
    } else {
        totals.threads += 1;
    }
    local.last = Some((cpu, elapsed));
}

struct Sample {
    origin: Instant,
    begin: Instant,
    cpu: u64,
    key: (usize, u64),
}

pub(crate) struct Callback {
    sample: Option<Sample>,
    entered: bool,
}

impl Drop for Callback {
    fn drop(&mut self) {
        drop(self.sample.take());
        if self.entered {
            LOCAL.with(|slot| {
                let mut local = slot.get();
                local.callback_depth -= 1;
                slot.set(local);
            });
        }
    }
}

pub(crate) fn guest_entry() {
    LOCAL.with(|slot| {
        let mut local = slot.get();
        if let Some(mut active) = local.active {
            active.reentered_guest = true;
            local.active = Some(active);
            slot.set(local);
        }
    });
}

pub(crate) fn callback(event: Event, seed: usize) -> Callback {
    let Some((origin, _)) = super::capture() else {
        return Callback {
            sample: None,
            entered: false,
        };
    };
    let key = key(event);
    let sample = LOCAL.with(|slot| {
        let mut local = slot.get();
        let nested = local.callback_depth != 0;
        local.callback_depth += 1;
        if nested {
            // Never sample nested Rust callbacks twice. An outer callback may
            // re-enter guest code, so its reported CPU cost remains inclusive.
            if let Some(mut active) = local.active {
                active.nested += 1;
                local.active = Some(active);
            }
            slot.set(local);
            return None;
        }
        local.eligible[key.0] += 1;
        let mut rng = if local.rng == 0 {
            seed as u64 ^ 0x9e3779b97f4a7c15
        } else {
            local.rng
        };
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        local.rng = rng;
        if rng & (RATE - 1) != 0 {
            slot.set(local);
            return None;
        }
        if let Ok(mut totals) = TOTALS.lock() {
            if totals.final_report {
                slot.set(local);
                return None;
            }
            for (sum, count) in totals.eligible.iter_mut().zip(local.eligible) {
                *sum += count;
            }
            local.eligible = [0; 8];
            totals.kinds[key.0].started += 1;
            if totals.keys.len() < KEYS || totals.keys.contains_key(&key) {
                totals.keys.entry(key).or_default().started += 1;
            } else {
                totals.overflow += 1;
            }
        }
        // Exclude aggregation-lock/setup work from the sampled callback span.
        let Some(cpu) = thread_cpu() else {
            if let Ok(mut totals) = TOTALS.lock() {
                totals.clock_errors += 1;
            }
            slot.set(local);
            return None;
        };
        let begin = Instant::now();
        local.active = Some(Active::default());
        slot.set(local);
        Some(Sample {
            origin,
            begin,
            cpu,
            key,
        })
    });
    Callback {
        sample,
        entered: true,
    }
}

impl Drop for Sample {
    fn drop(&mut self) {
        let end = Instant::now();
        let elapsed = end.duration_since(self.origin);
        let active = LOCAL
            .with(|slot| {
                let mut local = slot.get();
                let active = local.active.take();
                slot.set(local);
                active
            })
            .unwrap_or_default();
        // Cross-deadline samples stay started-but-incomplete. A thread CPU
        // clock cannot reconstruct how much ran before the wall deadline.
        if elapsed.as_secs() >= 60 {
            super::capture();
            return;
        }
        let Some(cpu) = thread_cpu() else {
            if let Ok(mut totals) = TOTALS.lock() {
                totals.clock_errors += 1;
            }
            return;
        };
        if let Ok(mut totals) = TOTALS.lock() {
            if totals.final_report {
                return;
            }
            LOCAL.with(|slot| {
                let mut local = slot.get();
                observation(
                    &mut local,
                    self.cpu,
                    self.begin.duration_since(self.origin).as_nanos() as u64,
                    &mut totals,
                );
                observation(&mut local, cpu, elapsed.as_nanos() as u64, &mut totals);
                slot.set(local);
            });
            let wall = end.duration_since(self.begin).as_nanos() as u64;
            let busy = cpu.saturating_sub(self.cpu);
            let add = |s: &mut Sum| {
                s.completed += 1;
                s.cpu += busy;
                s.wall += wall;
                s.parked += active.parked;
                s.nested += active.nested;
                if active.reentered_guest {
                    s.reentrant_cpu += busy;
                    s.reentrant_samples += 1;
                }
            };
            add(&mut totals.kinds[self.key.0]);
            if let Some(s) = totals.keys.get_mut(&self.key) {
                add(s);
            }
        }
    }
}

pub(crate) fn park_enter() -> Option<Instant> {
    LOCAL.with(|slot| {
        let mut local = slot.get();
        let mut active = local.active?;
        active.depth += 1;
        local.active = Some(active);
        slot.set(local);
        (active.depth == 1).then(Instant::now)
    })
}

pub(crate) fn park_exit(begin: Option<Instant>) {
    LOCAL.with(|slot| {
        let mut local = slot.get();
        if let Some(mut active) = local.active {
            active.depth = active.depth.saturating_sub(1);
            if let Some(begin) = begin {
                active.parked += begin.elapsed().as_nanos() as u64;
            }
            local.active = Some(active);
            slot.set(local);
        }
    });
}

pub(super) fn report(elapsed_ms: u64, final_report: bool) {
    let Ok(mut totals) = TOTALS.lock() else {
        return;
    };
    if totals.final_report || (!final_report && elapsed_ms / 5000 <= totals.last_report) {
        return;
    }
    totals.last_report = elapsed_ms / 5000;
    totals.final_report = final_report;
    eprintln!(
        "cpu-costs: elapsed_ms={elapsed_ms} final={final_report} rate=1/{RATE} observed_native_threads={} thread_cpu_ns={} thread_covered_wall_ns={} clock_errors={} address_overflow_samples={} (cumulative; first-displayed-present60s; thread coverage starts/ends at sampled callbacks, excludes replay/completion workers)",
        totals.threads, totals.thread_cpu, totals.thread_wall, totals.clock_errors, totals.overflow
    );
    for (i, s) in totals
        .kinds
        .iter()
        .enumerate()
        .filter(|(_, s)| s.started != 0)
    {
        eprintln!(
            "cpu-cost-kind: kind={} eligible_flushed={} sampled_started={} completed={} cpu_ns={} nonreentrant_cpu_ns={} wall_ns={} condvar_ns={} nested={} reentrant_samples={} (samples include clock observer cost; wall-cpu is offCPU, NOT necessarily guest parking; incomplete excluded)",
            NAMES[i],
            totals.eligible[i],
            s.started,
            s.completed,
            s.cpu,
            s.cpu.saturating_sub(s.reentrant_cpu),
            s.wall,
            s.parked,
            s.nested,
            s.reentrant_samples
        );
    }
    let mut keys: Vec<_> = totals
        .keys
        .iter()
        .filter(|(_, s)| s.completed != 0)
        .collect();
    keys.sort_unstable_by_key(|(_, s)| std::cmp::Reverse(s.cpu.saturating_sub(s.reentrant_cpu)));
    for ((kind, address), s) in keys.into_iter().take(8) {
        let name = if *kind == 0 {
            crate::active::with_boot(|boot| {
                boot.registry.name_at(host_cb::GuestAddr::new(*address))
            })
        } else {
            None
        };
        eprintln!(
            "cpu-cost-key: kind={} key={address:#x} name={name:?} completed={} cpu_ns={} nonreentrant_cpu_ns={} wall_ns={} condvar_ns={} reentrant_samples={}",
            NAMES[*kind],
            s.completed,
            s.cpu,
            s.cpu.saturating_sub(s.reentrant_cpu),
            s.wall,
            s.parked,
            s.reentrant_samples
        );
    }
    let nvns = nvn_report::snapshot(&totals);
    drop(totals);
    nvn_report::report(elapsed_ms, final_report, nvns);
}
