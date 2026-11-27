//! Native guest continuations live on their owning OS thread's stack.
//!
//! Native guest calls and guest-worker joins run without the kernel or worker
//! table lock. IPC teardown can join a service producer under the kernel lock;
//! event delivery must therefore never block acquiring that lock.

mod events;
mod gate;
mod incident;
mod owner_scope;
mod release_trace;
mod svc;
mod wait_host;
mod wake;
mod worker;

pub(crate) use events::EventNotifier;
pub(crate) use owner_scope::with_host_owners;
pub(crate) use release_trace::guest_call;
pub(crate) use wake::Wake;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Instant;

use kernel::{Kernel, ThreadId};

use crate::active;
use crate::fault::BootFault;

#[derive(Default)]
struct Threads {
    started: HashSet<ThreadId>,
    handles: Vec<JoinHandle<()>>,
}

pub(crate) struct Workers {
    threads: Mutex<Threads>,
    stopping: AtomicBool,
    epoch: Instant,
    native: OnceLock<Arc<compiled_guest::NativeGuest>>,
    kernel: OnceLock<Arc<Mutex<Kernel>>>,
    graphics: Arc<crate::graphics::Progress>,
    guest_wakes: Mutex<HashMap<ThreadId, Arc<Wake>>>,
    events: Mutex<VecDeque<events::EventWork>>,
    pub(crate) failure: Arc<OnceLock<BootFault>>,
    process_exit_seen: AtomicBool,
    incidents: Mutex<Vec<incident::Snapshot>>,
    run_limit_ms: Option<u64>,
}

impl Default for Workers {
    fn default() -> Self {
        Self {
            threads: Mutex::new(Threads::default()),
            stopping: AtomicBool::new(false),
            epoch: Instant::now(),
            native: OnceLock::new(),
            kernel: OnceLock::new(),
            graphics: Arc::default(),
            guest_wakes: Mutex::new(HashMap::new()),
            events: Mutex::new(VecDeque::new()),
            failure: Default::default(),
            process_exit_seen: AtomicBool::new(false),
            incidents: Mutex::new(Vec::new()),
            run_limit_ms: None,
        }
    }
}

impl Workers {
    pub(crate) fn graphics_progress(&self) -> &Arc<crate::graphics::Progress> {
        &self.graphics
    }

    pub(super) fn guest_wake(&self, thread: ThreadId) -> Arc<Wake> {
        self.guest_wakes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(thread)
            .or_insert_with(|| {
                let wake = Arc::new(Wake::default());
                self.graphics.guest.register_stop(&wake);
                wake
            })
            .clone()
    }

    pub(super) fn notify_guests(&self, ids: Vec<ThreadId>, process_exit: bool) {
        if process_exit && !self.process_exit_seen.swap(true, Ordering::AcqRel) {
            self.notify_all();
            return;
        }
        if ids.is_empty() {
            return;
        }
        let wakes: Vec<_> = {
            let wakes = self.guest_wakes.lock().unwrap_or_else(|e| e.into_inner());
            ids.iter()
                .filter_map(|id| wakes.get(id).cloned().map(|wake| (*id, wake)))
                .collect()
        };
        for (id, wake) in wakes {
            let traced = platform::frame_trace::active();
            if traced {
                platform::frame_trace::event(
                    "guest_notify_begin",
                    format_args!("guest={} generation={}", id.raw(), wake.snapshot()),
                );
            }
            wake.notify();
            if traced {
                platform::frame_trace::tail(
                    "guest_notify_end",
                    format_args!("guest={} generation={}", id.raw(), wake.snapshot()),
                );
            }
        }
    }

    fn notify_all(&self) {
        self.graphics.stop_guests();
    }

    pub(crate) fn new() -> Result<Arc<Self>, BootFault> {
        let mut workers = Self::default();
        if let Some(value) = std::env::var_os("ZELDA_RUN_LIMIT_MS") {
            let limit = value
                .to_str()
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|&value| value != 0)
                .ok_or_else(|| fault("ZELDA_RUN_LIMIT_MS must be positive milliseconds"))?;
            workers.run_limit_ms = Some(limit);
            eprintln!(
                "host: diagnostic native run budget {limit} ms; expiry saves an incident, not a game-fault claim"
            );
        }
        Ok(Arc::new(workers))
    }

    /// Start each admitted guest thread once. A core waiter gets an OS worker,
    /// too, but its worker must pass the scheduler gate before guest entry.
    pub(crate) fn start_runnable(self: &Arc<Self>) -> Result<(), BootFault> {
        self.native
            .get_or_init(|| active::with_rest(|rest| rest.native.clone()));
        if self.stopping.load(Ordering::Acquire) {
            return Ok(());
        }
        let candidates: Vec<_> = active::with_kernel(|kernel| {
            Ok(kernel
                .threads
                .threads
                .iter()
                .filter(|thread| thread.started && !thread.is_main && !thread.exited)
                .map(worker::Start::from_thread)
                .collect())
        })?;
        let mut threads = self
            .threads
            .lock()
            .map_err(|_| fault("worker table poisoned"))?;
        for start in candidates {
            if self.stopping.load(Ordering::Acquire) {
                break;
            }
            if threads.started.contains(&start.id) {
                continue;
            }
            let id = start.id;
            let boot = active::fork(id);
            let workers = self.clone();
            let handle = std::thread::Builder::new()
                .name(format!("guest-{}", id.raw()))
                .stack_size(kernel::HOST_STACK_BYTES as usize)
                .spawn(move || worker::run(workers, boot, start))
                .map_err(|error| fault(format!("could not spawn guest worker: {error}")))?;
            threads.started.insert(id);
            threads.handles.push(handle);
        }
        Ok(())
    }

    /// This host requests only native stop(0), encoded by the bridge as flag 1.
    /// Retained callback errors must be checked before decoding that raw flag.
    pub(crate) fn native_stop_requested(&self) -> bool {
        self.stopping.load(Ordering::Acquire)
    }

    /// Callbacks observe this flag; arbitrary native code cannot be preempted
    /// safely from another OS thread.
    pub(crate) fn shutdown(&self) {
        if !self.stopping.swap(true, Ordering::AcqRel) {
            if let Some(native) = self.native.get() {
                native.request_stop(0);
            }
        }
        self.notify_all();
    }

    /// Called by the boot owner after native entry unwinds, never by a worker.
    pub(crate) fn join(&self) -> Result<(), BootFault> {
        self.shutdown();
        let (handles, poisoned) = {
            // Poison is still reported, but cannot skip joining: guest mappings
            // must outlive even workers whose startup panicked under this lock.
            let (mut threads, poisoned) = match self.threads.lock() {
                Ok(threads) => (threads, false),
                Err(error) => (error.into_inner(), true),
            };
            (std::mem::take(&mut threads.handles), poisoned)
        };
        let mut failed = false;
        for handle in handles {
            if handle.join().is_err() {
                failed = true;
            }
        }
        if poisoned {
            return Err(fault("worker table poisoned"));
        }
        if failed {
            return Err(fault("guest worker panicked outside native entry"));
        }
        // A producer may fail after the last guest callback. Joining must not
        // turn that retained delivery failure into a successful process exit.
        self.failure_result()
    }
}

fn fault(detail: impl Into<String>) -> BootFault {
    BootFault::NativeThread {
        detail: detail.into(),
    }
}
