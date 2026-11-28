//! Maintained SPIRV-Tools performance pipeline with complete artifact reuse.
use super::{Artifact, CompileFailure};
pub(super) mod bounded;
pub(super) mod policy;
mod transform;
pub use cancellation::OptimizerCancellation;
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

/// Cancellation addresses the live child incarnation, not a recycled PID.
pub(super) mod cancellation {
    use platform::host::ChildInterrupt;
    use std::{
        cell::RefCell,
        io,
        process::Child,
        sync::{
            Arc, Mutex,
            atomic::{AtomicBool, Ordering},
        },
    };

    #[derive(Default)]
    pub struct OptimizerCancellation {
        stopped: AtomicBool,
        children: Mutex<Vec<Arc<ChildInterrupt>>>,
    }

    impl OptimizerCancellation {
        pub fn stopped(&self) -> bool {
            self.stopped.load(Ordering::Acquire)
        }

        pub fn stop(&self) {
            if self.stopped.swap(true, Ordering::AcqRel) {
                return;
            }
            super::wake_waiters();
            for fd in self.children.lock().unwrap().iter() {
                // The lane owns wait/reap. This only interrupts its exact child.
                if let Err(error) = fd.kill() {
                    eprintln!("native optimizer: cancel owned child: {error}");
                }
            }
        }
    }

    thread_local! {
        static CURRENT: RefCell<Option<Arc<OptimizerCancellation>>> = const { RefCell::new(None) };
    }

    pub(in super::super) fn scoped<T>(
        cancel: &Arc<OptimizerCancellation>,
        call: impl FnOnce() -> T,
    ) -> T {
        struct Restore(Option<Arc<OptimizerCancellation>>);
        impl Drop for Restore {
            fn drop(&mut self) {
                CURRENT.with(|current| current.replace(self.0.take()));
            }
        }
        let _restore = Restore(CURRENT.with(|current| current.replace(Some(cancel.clone()))));
        call()
    }

    pub(super) fn stopped() -> bool {
        CURRENT.with(|current| {
            current
                .borrow()
                .as_ref()
                .is_some_and(|owner| owner.stopped())
        })
    }

    pub(super) struct ChildRegistration(Arc<OptimizerCancellation>, Arc<ChildInterrupt>);

    impl ChildRegistration {
        pub(super) fn new(child: &mut Child) -> io::Result<Option<Self>> {
            let Some(owner) = CURRENT.with(|current| current.borrow().clone()) else {
                return Ok(None);
            };
            let mut children = owner.children.lock().unwrap();
            if owner.stopped() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "native compilation cancelled",
                ));
            }
            let Some(fd) = ChildInterrupt::register(child)? else {
                return Ok(None);
            };
            let fd = Arc::new(fd);
            children.push(fd.clone());
            drop(children);
            Ok(Some(Self(owner, fd)))
        }
    }

    impl Drop for ChildRegistration {
        fn drop(&mut self) {
            self.0
                .children
                .lock()
                .unwrap()
                .retain(|fd| !Arc::ptr_eq(fd, &self.1));
        }
    }
}

/// Tool lifetime and pipes inside one supervised compiler address budget.
mod process {
    use std::{
        io::{Read, Write},
        process::{Child, Command, Stdio},
    };

    struct Owned {
        child: Child,
        reaped: bool,
    }

    impl Owned {
        fn stop(&mut self) {
            if !self.reaped {
                let _ = self.child.kill();
                self.reaped = self.child.wait().is_ok();
            }
        }
    }

    impl Drop for Owned {
        fn drop(&mut self) {
            self.stop();
        }
    }

    pub(super) fn run(path: &str, options: &[&str], input: &[u8]) -> Result<Vec<u8>, String> {
        super::check_cancel().map_err(|error| error.to_string())?;
        let budget = platform::host::CompilerToolBudget::acquire()
            .map_err(|error| format!("compiler tool memory admission: {error}"))?;
        let mut command = Command::new(path);
        command
            .args(options)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        platform::host::configure_compiler(
            &mut command,
            budget.as_ref().map(|budget| budget.tool_bytes()),
            false,
        );
        let mut owned = Owned {
            child: command
                .spawn()
                .map_err(|error| format!("start {path}: {error}"))?,
            reaped: false,
        };
        let pid = owned.child.id();
        let cancellation = super::cancellation::ChildRegistration::new(&mut owned.child)
            .map_err(|error| format!("supervise {path}: {error}"))?;
        let mut stdin = owned
            .child
            .stdin
            .take()
            .ok_or("compiler tool stdin missing")?;
        let mut stdout = owned
            .child
            .stdout
            .take()
            .ok_or("compiler tool stdout missing")?;
        let mut stderr = owned
            .child
            .stderr
            .take()
            .ok_or("compiler tool stderr missing")?;
        // Retain the Child until actual wait succeeds. An I/O or pipe-thread error
        // must stop/reap the tool BEFORE the worker's full budget is restored.
        let (status, output, error, written) = std::thread::scope(|scope| {
            let writer = std::thread::Builder::new()
                .name("compiler-input".into())
                .spawn_scoped(scope, move || stdin.write_all(input))
                .map_err(|error| {
                    owned.stop();
                    format!("compiler input thread: {error}")
                })?;
            let errors = std::thread::Builder::new()
                .name("compiler-errors".into())
                .spawn_scoped(scope, move || {
                    let mut bytes = Vec::new();
                    stderr.read_to_end(&mut bytes).map(|_| bytes)
                })
                .map_err(|error| {
                    owned.stop();
                    format!("compiler error thread: {error}")
                })?;
            let mut output = Vec::new();
            let read = stdout.read_to_end(&mut output);
            if read.is_err() {
                owned.stop();
            }
            let status = owned.child.wait().map_err(|error| {
                owned.stop();
                format!("wait {path}: {error}")
            })?;
            owned.reaped = true;
            let written = writer
                .join()
                .map_err(|_| "compiler input writer panicked".to_owned())?;
            let error = errors
                .join()
                .map_err(|_| "compiler stderr reader panicked".to_owned())?
                .map_err(|error| format!("read {path} stderr: {error}"))?;
            read.map_err(|error| format!("read {path} stdout: {error}"))?;
            Ok::<_, String>((status, output, error, written))
        })?;
        if !status.success() {
            if cancellation.is_some()
                && platform::host::ChildInterrupt::killed(status)
                && super::cancellation::stopped()
            {
                eprintln!(
                    "native.optimizer_cancel child={pid} reaped=true pipes_joined=true status={status}"
                );
                return Err("native shader compilation cancelled".into());
            }
            return Err(format!(
                "{path} exited {status}: {}",
                String::from_utf8_lossy(&error)
            ));
        }
        written.map_err(|error| format!("write {path}: {error}"))?;
        if !error.is_empty() {
            eprintln!(
                "native optimizer diagnostics: {}",
                String::from_utf8_lossy(&error)
            );
        }
        Ok(output)
    }
}
