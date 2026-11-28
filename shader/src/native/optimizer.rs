//! Maintained SPIRV-Tools performance pipeline with complete artifact reuse.
use super::{Artifact, CompileFailure};
pub(super) mod bounded;
pub(super) mod cancellation;
pub(super) mod policy;
pub use cancellation::OptimizerCancellation;
mod process;
mod transform;
use process::run;
use std::{
    sync::{
        Condvar, Mutex, OnceLock, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::Instant,
};

static VERIFIED: OnceLock<Result<(), String>> = OnceLock::new();
static COMPILED: AtomicU64 = AtomicU64::new(0);
static CACHE_HITS: AtomicU64 = AtomicU64::new(0);
static INPUT_BYTES: AtomicU64 = AtomicU64::new(0);
static OUTPUT_BYTES: AtomicU64 = AtomicU64::new(0);
static COMPILE_MS: AtomicU64 = AtomicU64::new(0);

pub(super) fn progress() -> super::OptimizerProgress {
    super::OptimizerProgress {
        active: active_slots(),
        completed: COMPILED.load(Ordering::Relaxed),
        cache_hits: CACHE_HITS.load(Ordering::Relaxed),
    }
}

pub(super) fn verify() -> Result<(), CompileFailure> {
    VERIFIED.get_or_init(|| {
        // The standalone CLIs contribute build-time pass-list/identity
        // inputs. Only this owned executable and its libraries execute.
        for (path, expected) in [
            (env!("ZELDA_SPIRV_NATIVE_OPT_PATH"), env!("ZELDA_SPIRV_NATIVE_OPT_HASH")),
            (env!("ZELDA_SPIRV_OPT_LIBRARY_PATH"), env!("ZELDA_SPIRV_OPT_LIBRARY_HASH")),
            (env!("ZELDA_SPIRV_CORE_LIBRARY_PATH"), env!("ZELDA_SPIRV_CORE_LIBRARY_HASH")),
        ] {
            let bytes = std::fs::read(path).map_err(|error| format!("read {path}: {error}"))?;
            let actual = crate::identity::hex_encode(&crate::sha256::sha256(&bytes));
            if actual != expected {
                return Err(format!("SPIRV-Tools input changed since build: {path}; rebuild shader"));
            }
        }
        eprintln!("native compiler: maintained SPIRV-Tools -O, Vulkan1.4, preserve bindings/interface/spec constants, validate input and output; max_active_optimizer_heaps={} per-process, cold preparation uses supervised memory-bounded jobs, typed artifact cache enabled", ACTIVE);
        Ok(())
    }).clone().map_err(CompileFailure::Optimizer)
}

pub(super) fn cache_hit() {
    let count = CACHE_HITS.fetch_add(1, Ordering::Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!("native optimizer: optimized typed disk-cache hits={count}");
    }
}

pub(super) fn optimize(
    artifact: &mut Artifact,
    large_cfg: bool,
    dynamic_texture_offsets: bool,
) -> Result<(), CompileFailure> {
    let _slot = Slot::acquire()?;
    let started = Instant::now();
    if large_cfg {
        eprintln!(
            "native optimizer: large-CFG policy=maintained-O/local-redundancy input_words={} function_blocks>8192; global value-numbering exceeded 19GiB on captured native CFG; input/output validation retained",
            artifact.spirv.len()
        );
    }
    let (bytes_in, bytes_out) = transform::optimize(artifact, large_cfg, dynamic_texture_offsets)?;
    INPUT_BYTES.fetch_add(bytes_in, Ordering::Relaxed);
    OUTPUT_BYTES.fetch_add(bytes_out, Ordering::Relaxed);
    COMPILE_MS.fetch_add(started.elapsed().as_millis() as u64, Ordering::Relaxed);
    let count = COMPILED.fetch_add(1, Ordering::Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!(
            "native optimizer: optimized={count} input_bytes={} output_bytes={} accumulated_cpu_wall_ms={} pipeline=maintained-O-based input_and_output_validated=true",
            INPUT_BYTES.load(Ordering::Relaxed),
            OUTPUT_BYTES.load(Ordering::Relaxed),
            COMPILE_MS.load(Ordering::Relaxed)
        );
    }
    Ok(())
}

pub(super) fn check_cancel() -> Result<(), CompileFailure> {
    if cancellation::stopped() {
        Err(CompileFailure::Optimizer(
            "native shader compilation cancelled".into(),
        ))
    } else {
        Ok(())
    }
}

// Bound simultaneous external IR heaps, independently of source worker count.
const ACTIVE: usize = 8;
static RUNNING: Mutex<usize> = Mutex::new(0);
static AVAILABLE: Condvar = Condvar::new();

fn active_slots() -> usize {
    *RUNNING.lock().expect("optimizer scheduling lock poisoned")
}

fn wake_waiters() {
    // Serialize notification with the final check before a waiter releases
    // RUNNING.
    let _running = RUNNING.lock().unwrap_or_else(|error| error.into_inner());
    AVAILABLE.notify_all();
}

fn poisoned<T>(_: PoisonError<T>) -> CompileFailure {
    CompileFailure::Optimizer("optimizer scheduling lock poisoned".into())
}

struct Slot;

impl Slot {
    fn acquire() -> Result<Self, CompileFailure> {
        let mut running = RUNNING.lock().map_err(poisoned)?;
        loop {
            check_cancel()?;
            if *running < ACTIVE {
                *running += 1;
                return Ok(Self);
            }
            running = AVAILABLE.wait(running).map_err(poisoned)?;
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut running = RUNNING.lock().expect("optimizer scheduling lock poisoned");
        *running = running.checked_sub(1).expect("optimizer slot ownership");
        AVAILABLE.notify_one();
    }
}
