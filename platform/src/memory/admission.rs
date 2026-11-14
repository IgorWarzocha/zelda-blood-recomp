//! Shared host-memory admission for CPU IR heaps and native driver creation.
use std::{
    io,
    sync::{
        Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Default)]
struct State {
    active: usize,
    reserved: u64,
    exclusive: bool,
    exclusive_waiters: usize,
    last_reclaim: Option<Instant>,
}

static STATE: Mutex<State> = Mutex::new(State {
    active: 0,
    reserved: 0,
    exclusive: false,
    exclusive_waiters: 0,
    last_reclaim: None,
});
static CHANGED: Condvar = Condvar::new();

/// Credits describe a compiler's transient heap, not cached artifacts or GPU
/// resource lifetimes. Release only after its real create/process returns.
pub struct CompilationPermit {
    bytes: u64,
    exclusive: bool,
}

impl CompilationPermit {
    pub fn acquire(estimate: u64, exclusive: bool, cancel: &AtomicBool) -> io::Result<Self> {
        Self::admit(estimate, exclusive, false, true, cancel)
    }

    /// Driver IR estimate shared by preparation and live creation, not a hard
    /// bound on opaque driver allocations. The runner owns process containment.
    pub fn driver_estimate(words: usize) -> u64 {
        (64u64 << 20).saturating_add((words as u64).saturating_mul(256))
    }

    /// Includes desktop/system reserve, but never treats swap as available RAM.
    pub fn driver_headroom(words: usize) -> u64 {
        Self::driver_estimate(words).saturating_add(system_reserve())
    }

    /// Conservative expansion basis retained for the one allocation-failure
    /// retry. Reserving it up front strands unused whole-job ceilings.
    pub fn cold_estimate(code_bytes: usize) -> u64 {
        (512u64 << 20)
            .saturating_add((code_bytes as u64).saturating_mul(131072))
            .max(2u64 << 30)
    }

    /// First-pass whole-job ceiling, enforced by worker/tool RLIMIT_AS rather
    /// than inferred from an optimizer's temporarily small resident set.
    /// Large expansions may exhaust this class and use the existing retry.
    pub fn cold_initial_estimate(code_bytes: usize) -> u64 {
        (512u64 << 20)
            .saturating_add((code_bytes as u64).saturating_mul(8192))
            .max(1u64 << 30)
            .min(Self::cold_estimate(code_bytes))
    }

    pub fn cold_headroom(code_bytes: usize) -> u64 {
        Self::cold_initial_estimate(code_bytes).saturating_add(system_reserve())
    }

    /// Replay can hold unsubmitted work and resources needed by that work.
    /// Fail visibly rather than waiting for its own retirement to free memory.
    pub fn try_acquire_driver(words: usize) -> io::Result<Self> {
        Self::admit(
            Self::driver_estimate(words),
            false,
            false,
            false,
            &AtomicBool::new(false),
        )
    }

    pub fn acquire_isolated(
        estimate: u64,
        exclusive: bool,
        cancel: &AtomicBool,
    ) -> io::Result<Self> {
        Self::admit(estimate, exclusive, true, true, cancel)
    }

    /// A live dependency may use a bounded isolated probe but cannot wait for
    /// memory held by its own unsubmitted replay prefix.
    pub fn try_acquire_isolated(estimate: u64, cancel: &AtomicBool) -> io::Result<Self> {
        Self::admit(estimate, false, true, false, cancel)
    }

    fn admit(
        estimate: u64,
        exclusive: bool,
        bounded: bool,
        wait: bool,
        cancel: &AtomicBool,
    ) -> io::Result<Self> {
        let mut state = STATE
            .lock()
            .map_err(|_| io::Error::other("compiler admission poisoned"))?;
        if exclusive {
            state.exclusive_waiters += 1;
        }
        let started = Instant::now();
        let mut reported = false;
        let mut file_reclaimed = false;
        loop {
            let pressure = super::memory_pressure();
            let available = pressure.map_or(0, |p| p.available_bytes);
            let reserve = system_reserve();
            // Outstanding credits are conservative: resident portions may
            // already be charged in MemAvailable. Never count swap as RAM.
            let headroom = available
                .saturating_sub(reserve)
                .saturating_sub(state.reserved);
            let ordered = !state.exclusive
                && if exclusive {
                    state.active == 0
                } else {
                    state.exclusive_waiters == 0
                };
            let cancelled = cancel.load(Ordering::Acquire);
            if !cancelled
                && headroom < estimate
                && pressure
                    .and_then(|p| p.heap)
                    .is_some_and(|heap| heap.free_arena_bytes >= 64 * 1024 * 1024)
                && state
                    .last_reclaim
                    .is_none_or(|last| last.elapsed() >= Duration::from_secs(30))
            {
                // Completed jobs leave allocator-free pages while another driver
                // call still holds credits. Reclaim those pages under pressure;
                // live permits and grant ordering are unchanged. Pace globally.
                state.last_reclaim = Some(Instant::now());
                match super::release_idle_heap() {
                    Some(release) => eprintln!(
                        "compiler.memory reclaim released={} free_before={} free_after={} rss_before={:?} rss_after={:?} active={} reserved={}; allocator-free pages only, live admission credits unchanged",
                        release.released,
                        release.before.free_arena_bytes,
                        release.after.free_arena_bytes,
                        release.rss_before,
                        release.rss_after,
                        state.active,
                        state.reserved,
                    ),
                    None => eprintln!("compiler.memory reclaim unsupported"),
                }
                continue;
            }
            if !cancelled
                && pressure.is_some()
                && ordered
                && state.active == 0
                && headroom < estimate
                && !file_reclaimed
            {
                // Each consumer gets one measured reclaim attempt. A previous
                // job's small deficit must not suppress a later larger one.
                file_reclaimed = true;
                let required = reserve
                    .saturating_add(state.reserved)
                    .saturating_add(estimate);
                if super::cgroup::reclaim_file_headroom(required) {
                    continue;
                }
            }
            let limited_probe = bounded && state.active == 0 && headroom >= 256 * 1024 * 1024;
            if pressure.is_some()
                && !cancelled
                && ordered
                && (headroom >= estimate || limited_probe)
            {
                let isolated = exclusive || headroom < estimate;
                let bytes = if isolated { headroom } else { estimate };
                if exclusive {
                    state.exclusive_waiters -= 1;
                }
                if isolated {
                    state.exclusive = true;
                }
                state.active += 1;
                state.reserved += bytes;
                return Ok(Self {
                    bytes,
                    exclusive: isolated,
                });
            }
            if cancelled
                || pressure.is_none()
                || !wait
                || (state.active == 0 && started.elapsed() > Duration::from_secs(60))
            {
                if exclusive {
                    state.exclusive_waiters -= 1;
                    CHANGED.notify_all();
                }
                return Err(io::Error::other(format!(
                    "compiler admission unavailable cancelled={cancelled} available={available} reserved={} requested={estimate} active={} exclusive={exclusive} ordered={ordered} wait={wait}",
                    state.reserved, state.active,
                )));
            }
            if !reported {
                eprintln!(
                    "compiler.memory boundary pressure={pressure:?} limiting_group={:?}",
                    super::cgroup::diagnostic(),
                );
                eprintln!(
                    "compiler.memory waiting available={available} reserved={} requested={estimate} reserve={reserve} active={} exclusive_requested={exclusive} exclusive_active={} exclusive_waiters={}; admission credits/order, not evidence of OS memory pressure",
                    state.reserved, state.active, state.exclusive, state.exclusive_waiters
                );
                reported = true;
            }
            state = CHANGED
                .wait_timeout(state, Duration::from_millis(100))
                .map_err(|_| io::Error::other("compiler admission poisoned"))?
                .0;
        }
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }
}

impl Drop for CompilationPermit {
    fn drop(&mut self) {
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        state.active -= 1;
        state.reserved -= self.bytes;
        if self.exclusive {
            state.exclusive = false;
        }
        CHANGED.notify_all();
    }
}

fn system_reserve() -> u64 {
    let total = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|text| {
            text.lines().find_map(|line| {
                line.strip_prefix("MemTotal:")?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()?
                    .checked_mul(1024)
            })
        })
        .unwrap_or(0);
    (total / 16).max(256 * 1024 * 1024)
}
