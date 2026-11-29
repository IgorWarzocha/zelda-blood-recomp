//! Shared host-memory admission for CPU IR heaps and native driver creation.
mod driver;
mod request;
pub use driver::DriverKind;
pub use request::{DriverAdmissionRequest, IsolatedAdmissionRequest};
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
    last_heap_probe: Option<Instant>,
    heap_probe_active: bool,
    drivers: driver::Budget,
    generation: u64,
}

static STATE: Mutex<State> = Mutex::new(State {
    active: 0,
    reserved: 0,
    exclusive: false,
    exclusive_waiters: 0,
    last_reclaim: None,
    last_heap_probe: None,
    heap_probe_active: false,
    drivers: driver::Budget::new(),
    generation: 0,
});
static CHANGED: Condvar = Condvar::new();

// Smallest address-space budget offered to an isolated child. This is an
// admission policy floor, not proof that the compiler or fallback will fit.
const ISOLATED_FLOOR: u64 = 256 << 20;

fn changed(state: &mut State) {
    state.generation = state.generation.wrapping_add(1);
    CHANGED.notify_all();
}

/// Credits describe a compiler's transient heap, not cached artifacts or GPU
/// resource lifetimes. Release only after its real create/process returns.
#[derive(Debug)]
pub struct CompilationPermit {
    bytes: u64,
    exclusive: bool,
    driver: Option<driver::Reservation>,
}

#[derive(Clone, Copy, Debug)]
pub struct CompilationWait {
    pub available_bytes: u64,
    pub requested_bytes: u64,
    pub reserve_bytes: u64,
    pub reserved_bytes: u64,
    pub active: usize,
    pub ordered: bool,
    pub allocation_limited: bool,
}

impl CompilationWait {
    pub fn required_bytes(self) -> u64 {
        self.reserve_bytes
            .saturating_add(self.reserved_bytes)
            .saturating_add(self.requested_bytes)
    }

    pub fn pressure_bytes(self) -> u64 {
        let required = self.required_bytes();
        if self.available_bytes < required {
            required
        } else {
            0
        }
    }
}

/// Waiting is not a failed allocation or permission to start a driver call.
/// A live consumer must return its renderer loan and arrange real reclamation.
#[derive(Debug)]
pub enum DriverAdmission {
    Granted(CompilationPermit),
    Waiting(CompilationWait),
}

impl DriverAdmission {
    fn into_permit(self) -> io::Result<CompilationPermit> {
        match self {
            Self::Granted(permit) => Ok(permit),
            Self::Waiting(wait) => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                format!("compiler admission pending: {wait:?}"),
            )),
        }
    }
}

impl CompilationPermit {
    pub fn acquire(estimate: u64, exclusive: bool, cancel: &AtomicBool) -> io::Result<Self> {
        Self::admit(
            estimate, exclusive, None, true, cancel, &mut false, None, None, &mut None,
        )
        .and_then(DriverAdmission::into_permit)
    }

    /// Whole-call floor shared by preparation, live creation and owner-side
    /// reclamation. Learned driver envelopes may require more at admission.
    /// This is not a hard bound on opaque allocations; containment stays live.
    pub fn driver_estimate(words: usize) -> u64 {
        driver::initial_estimate(words)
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
        let external_opt = std::env::var_os("ZELDA_SPIRV_OPT").is_some_and(|v| v == "1");
        if external_opt {
            (512u64 << 20)
                .saturating_add((code_bytes as u64).saturating_mul(8192))
                .max(1u64 << 30)
                .min(Self::cold_estimate(code_bytes))
        } else {
            (128u64 << 20)
                .saturating_add((code_bytes as u64).saturating_mul(2048))
                .max(256u64 << 20)
                .min(Self::cold_estimate(code_bytes))
        }
    }

    pub fn cold_headroom(code_bytes: usize) -> u64 {
        Self::cold_initial_estimate(code_bytes).saturating_add(system_reserve())
    }

    /// Replay can hold unsubmitted work and resources needed by that work.
    /// Fail visibly rather than waiting for its own retirement to free memory.
    pub fn try_acquire_driver(words: usize) -> io::Result<Self> {
        Self::try_acquire_driver_for(words, DriverKind::Unspecified)
    }

    pub fn try_acquire_driver_for(words: usize, kind: DriverKind) -> io::Result<Self> {
        DriverAdmissionRequest::for_pipeline(words, kind, 1, true)
            .poll(&AtomicBool::new(false))
            .and_then(DriverAdmission::into_permit)
    }

    pub fn wake_waiters() {
        // Publish cancellation/headroom before calling. Serialize with the
        // predicate-to-condvar transition so that notification cannot be lost.
        let mut state = STATE.lock().unwrap_or_else(|error| error.into_inner());
        changed(&mut state);
    }

    pub fn acquire_isolated(
        estimate: u64,
        exclusive: bool,
        cancel: &AtomicBool,
    ) -> io::Result<Self> {
        Self::admit(
            estimate,
            exclusive,
            Some(ISOLATED_FLOOR.min(estimate)),
            true,
            cancel,
            &mut false,
            None,
            None,
            &mut None,
        )
        .and_then(DriverAdmission::into_permit)
    }

    /// A live dependency may use a bounded isolated probe but cannot wait for
    /// memory held by its own unsubmitted replay prefix.
    pub fn try_acquire_isolated(estimate: u64, cancel: &AtomicBool) -> io::Result<Self> {
        Self::admit(
            estimate,
            false,
            Some(ISOLATED_FLOOR.min(estimate)),
            false,
            cancel,
            &mut false,
            None,
            None,
            &mut None,
        )
        .and_then(DriverAdmission::into_permit)
    }

    fn admit(
        estimate: u64,
        exclusive: bool,
        floor: Option<u64>,
        wait: bool,
        cancel: &AtomicBool,
        file_reclaimed: &mut bool,
        driver_work: Option<driver::Work>,
        ticket: Option<driver::Ticket>,
        observed_generation: &mut Option<u64>,
    ) -> io::Result<DriverAdmission> {
        *observed_generation = None;
        let mut state = STATE
            .lock()
            .map_err(|_| io::Error::other("compiler admission poisoned"))?;
        if exclusive {
            state.exclusive_waiters += 1;
            changed(&mut state);
        }
        let started = Instant::now();
        let mut reported: Option<Instant> = None;
        loop {
            let pressure = super::memory_headroom();
            let available = pressure.map_or(0, |p| p.available_bytes);
            let total = system_total();
            let reserve = (total / 16).max(256 * 1024 * 1024);
            let reserved = state.reserved;
            state.drivers.observe(pressure, reserve, reserved);
            let estimate = driver_work.map_or(estimate, |work| state.drivers.estimate(work));
            // Outstanding credits are conservative: resident portions may
            // already be charged in MemAvailable. Never count swap as RAM.
            let headroom = available
                .saturating_sub(reserve)
                .saturating_sub(state.reserved);
            let drain = ticket.is_some() && driver_work.is_none();
            let minimum = floor.unwrap_or(estimate);
            let reclaim_target = if drain { minimum } else { estimate };
            let allocation_limited = driver_work.map_or_else(
                || {
                    ticket.map_or_else(
                        || state.drivers.priority(),
                        |ticket| !state.drivers.is_oldest(ticket),
                    )
                },
                |work| !state.drivers.eligible(work, headroom, ticket),
            );
            let ordered = !allocation_limited
                && !state.exclusive
                && if exclusive || drain {
                    state.active == 0
                } else {
                    state.exclusive_waiters == 0
                };
            let cancelled = cancel.load(Ordering::Acquire);
            let capacity = pressure
                .and_then(|p| p.cgroup_limit)
                .map_or(total, |limit| total.min(limit));
            let terminal = if cancelled {
                Some((io::ErrorKind::Interrupted, "compiler admission cancelled"))
            } else if minimum == 0 || minimum > estimate {
                Some((
                    io::ErrorKind::InvalidInput,
                    "invalid compiler memory request",
                ))
            } else if pressure.is_none() || total == 0 {
                Some((
                    io::ErrorKind::Unsupported,
                    "compiler memory observation unavailable",
                ))
            } else if minimum > capacity.saturating_sub(reserve) {
                Some((
                    io::ErrorKind::InvalidInput,
                    "compiler minimum exceeds physical admission capacity",
                ))
            } else {
                None
            };
            if let Some((kind, reason)) = terminal {
                if exclusive {
                    state.exclusive_waiters -= 1;
                    changed(&mut state);
                }
                return Err(io::Error::new(
                    kind,
                    format!(
                        "{reason}: available={available} capacity={capacity} reserve={reserve} reserved={} preferred={estimate} minimum={minimum} active={}",
                        state.reserved, state.active
                    ),
                ));
            }
            if !cancelled
                && headroom < reclaim_target
                && !state.heap_probe_active
                && state
                    .last_heap_probe
                    .is_none_or(|last| last.elapsed() >= Duration::from_secs(1))
                && state
                    .last_reclaim
                    .is_none_or(|last| last.elapsed() >= Duration::from_secs(30))
            {
                // mallinfo2/trim can wait on driver allocator arenas. One
                // globally paced probe may do so, never the credit mutex that
                // every returning compiler needs to release its reservation.
                state.last_heap_probe = Some(Instant::now());
                state.heap_probe_active = true;
                drop(state);
                let probe_started = Instant::now();
                let release = super::heap_usage()
                    .filter(|heap| heap.free_arena_bytes >= 64 * 1024 * 1024)
                    .and_then(|_| super::release_idle_heap());
                state = STATE
                    .lock()
                    .map_err(|_| io::Error::other("compiler admission poisoned"))?;
                state.heap_probe_active = false;
                match release {
                    Some(release) => eprintln!(
                        "compiler.memory reclaim released={} free_before={} free_after={} rss_before={:?} rss_after={:?} active={} reserved={} probe_ms={}; allocator-free pages only, live admission credits unchanged",
                        release.released,
                        release.before.free_arena_bytes,
                        release.after.free_arena_bytes,
                        release.rss_before,
                        release.rss_after,
                        state.active,
                        state.reserved,
                        probe_started.elapsed().as_millis(),
                    ),
                    None => (),
                }
                if release.is_some() {
                    state.last_reclaim = Some(Instant::now());
                }
                continue;
            }
            if !cancelled
                && pressure.is_some()
                && ordered
                && state.active == 0
                && headroom < reclaim_target
                && !*file_reclaimed
            {
                // Each consumer gets one measured reclaim attempt. A previous
                // job's small deficit must not suppress a later larger one.
                *file_reclaimed = true;
                let required = reserve
                    .saturating_add(state.reserved)
                    .saturating_add(reclaim_target);
                if super::cgroup::reclaim_file_headroom(required) {
                    continue;
                }
            }
            let limited_probe = floor.is_some() && state.active == 0 && headroom >= minimum;
            if pressure.is_some()
                && !cancelled
                && ordered
                && (headroom >= estimate || limited_probe)
            {
                let isolated = exclusive || drain || headroom < estimate;
                let bytes = if isolated {
                    headroom.min(estimate)
                } else {
                    estimate
                };
                if exclusive {
                    state.exclusive_waiters -= 1;
                }
                if isolated {
                    state.exclusive = true;
                }
                state.active += 1;
                state.reserved += bytes;
                if drain {
                    eprintln!(
                        "compiler.memory isolated retry admitted preferred={estimate} minimum={minimum} granted={bytes} available={available} reserve={reserve} capacity={capacity}; exclusive bounded child, no capacity increase"
                    );
                }
                let driver =
                    driver_work.map(|work| state.drivers.admit(work, pressure, bytes, headroom));
                changed(&mut state);
                return Ok(DriverAdmission::Granted(Self {
                    bytes,
                    exclusive: isolated,
                    driver,
                }));
            }
            if !wait {
                if exclusive {
                    state.exclusive_waiters -= 1;
                    changed(&mut state);
                }
                // The failed authoritative predicate and its wake revision
                // are observed under the same mutex.
                *observed_generation = Some(state.generation);
                return Ok(DriverAdmission::Waiting(CompilationWait {
                    available_bytes: available,
                    requested_bytes: estimate,
                    reserve_bytes: reserve,
                    reserved_bytes: state.reserved,
                    active: state.active,
                    ordered,
                    allocation_limited,
                }));
            }
            if reported.is_none_or(|last| last.elapsed() >= Duration::from_secs(5)) {
                eprintln!(
                    "compiler.memory boundary pressure={pressure:?} limiting_group={:?}",
                    super::cgroup::diagnostic(),
                );
                eprintln!(
                    "compiler.memory waiting elapsed_ms={} available={available} reserved={} requested={estimate} reserve={reserve} active={} exclusive_requested={exclusive} exclusive_active={} exclusive_waiters={}; waiting for external headroom or actual permit release, cancellable, no job deadline",
                    started.elapsed().as_millis(),
                    state.reserved,
                    state.active,
                    state.exclusive,
                    state.exclusive_waiters
                );
                reported = Some(Instant::now());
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

    pub fn driver_completed(&mut self) {
        if let Some(driver) = &mut self.driver {
            driver.successful = true;
        }
    }
}

impl Drop for CompilationPermit {
    fn drop(&mut self) {
        let pressure = self.driver.and_then(|_| super::memory_headroom());
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        state.active -= 1;
        state.reserved -= self.bytes;
        if self.exclusive {
            state.exclusive = false;
        }
        if let Some(driver) = self.driver {
            let headroom = pressure
                .map_or(0, |p| p.available_bytes)
                .saturating_sub(system_reserve())
                .saturating_sub(state.reserved);
            state.drivers.complete(driver, pressure, headroom);
        }
        changed(&mut state);
    }
}

fn system_reserve() -> u64 {
    (system_total() / 16).max(256 * 1024 * 1024)
}

fn system_total() -> u64 {
    std::fs::read_to_string("/proc/meminfo")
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
        .unwrap_or(0)
}
