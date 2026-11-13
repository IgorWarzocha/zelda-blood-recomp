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
        Self::admit(estimate, exclusive, false, cancel)
    }

    pub fn acquire_isolated(
        estimate: u64,
        exclusive: bool,
        cancel: &AtomicBool,
    ) -> io::Result<Self> {
        Self::admit(estimate, exclusive, true, cancel)
    }

    fn admit(
        estimate: u64,
        exclusive: bool,
        bounded: bool,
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
                && ordered
                && state.active == 0
                && headroom < estimate
                && pressure
                    .and_then(|p| p.heap)
                    .is_some_and(|heap| heap.free_arena_bytes >= 64 * 1024 * 1024)
                && state
                    .last_reclaim
                    .is_none_or(|last| last.elapsed() >= Duration::from_secs(30))
            {
                // Admission is idle: reclaim only already-free allocator pages,
                // then measure headroom again before granting an isolated limit.
                // Pace globally so a queue cannot trim on every compilation.
                state.last_reclaim = Some(Instant::now());
                match super::release_idle_heap() {
                    Some(release) => eprintln!(
                        "compiler.memory reclaim released={} free_before={} free_after={} rss_before={:?} rss_after={:?}",
                        release.released,
                        release.before.free_arena_bytes,
                        release.after.free_arena_bytes,
                        release.rss_before,
                        release.rss_after,
                    ),
                    None => eprintln!("compiler.memory reclaim unsupported"),
                }
                continue;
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
                || (state.active == 0 && started.elapsed() > Duration::from_secs(60))
            {
                if exclusive {
                    state.exclusive_waiters -= 1;
                    CHANGED.notify_all();
                }
                return Err(io::Error::other(format!(
                    "compiler admission unavailable cancelled={cancelled} available={available} reserved={} requested={estimate} active={} exclusive={exclusive}",
                    state.reserved, state.active,
                )));
            }
            if !reported {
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
