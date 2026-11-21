//! Optional observed stages share prepared artifacts with live demand. One
//! background owner admits work only while no live compilation needs the CPU.
use super::{
    startup::hex,
    startup_graphics::{GraphicsStartupProduct, GraphicsStartupWorker},
    *,
};
use platform::memory::CompilationPermit;
use std::{
    collections::{HashSet, VecDeque},
    sync::{
        Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::Instant,
};

type Key = [u8; 32];

#[derive(Default)]
struct Queue {
    order: VecDeque<Key>,
    pending: HashSet<Key>,
    active: Option<Key>,
    demanded: Option<Key>,
    ready: HashMap<Key, GraphicsStartupProduct>,
    demand: usize,
    retained: usize,
    capacity: usize,
    stopped: bool,
    cached: usize,
    compiled: usize,
    unsupported: usize,
    failed: usize,
    claimed: usize,
    joined: usize,
}

struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
    cancel: AtomicBool,
}

pub(super) struct Inventory {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}

pub(super) struct Demand(Arc<Shared>);

impl Inventory {
    pub(super) fn start(
        keys: Vec<Key>,
        mut worker: GraphicsStartupWorker,
        caps: nvn::GpuCaps,
        capacity: usize,
    ) -> Result<Self, BootFault> {
        let total = keys.len();
        let shared = Arc::new(Shared {
            queue: Mutex::new(Queue {
                pending: keys.iter().copied().collect(),
                order: keys.into(),
                capacity,
                ..Queue::default()
            }),
            wake: Condvar::new(),
            cancel: AtomicBool::new(false),
        });
        let owned = Arc::clone(&shared);
        let thread = std::thread::Builder::new()
            .name("native-stage-inventory".into())
            .spawn(move || {
                let _exit = WorkerExit {
                    shared: Arc::clone(&owned),
                    started: Instant::now(),
                    total,
                };
                loop {
                    let key = {
                        let mut queue = owned.queue.lock().unwrap_or_else(|e| e.into_inner());
                        loop {
                            if owned.cancel.load(Ordering::Acquire) {
                                return;
                            }
                            if queue.demand != 0 {
                                queue = owned.wake.wait(queue).unwrap_or_else(|e| e.into_inner());
                                continue;
                            }
                            let Some(key) = queue.order.pop_front() else {
                                return;
                            };
                            if queue.pending.remove(&key) {
                                queue.active = Some(key);
                                break key;
                            }
                        }
                    };
                    let product = worker.prepare(key, &owned.cancel).and_then(|product| {
                        if let Some(product) = &product {
                            product.qualify(&caps)?;
                        }
                        Ok(product)
                    });
                    let mut queue = owned.queue.lock().unwrap_or_else(|e| e.into_inner());
                    queue.active = None;
                    match product {
                        Ok(Some(product)) => {
                            queue.cached += usize::from(product.hit);
                            queue.compiled += usize::from(!product.hit);
                            // Consuming a retained product transfers its existing
                            // credit to Compilation; it cannot refill this budget.
                            if queue.demanded == Some(key) || queue.retained < queue.capacity {
                                queue.retained += 1;
                                queue.ready.insert(key, product);
                            }
                        }
                        Ok(None) => queue.unsupported += 1,
                        Err(error) => {
                            queue.failed += 1;
                            if queue.failed == 1 && !owned.cancel.load(Ordering::Acquire) {
                                eprintln!(
                                    "native.startup background stage declined key={}: {error}",
                                    hex(key)
                                );
                            }
                        }
                    }
                    drop(queue);
                    owned.wake.notify_all();
                }
            })
            .map_err(fault)?;
        Ok(Self {
            shared,
            worker: Some(thread),
        })
    }

    /// Remove queued work from optional admission. An already running exact
    /// request is the only background job a live consumer ever joins.
    pub(super) fn demand(
        &self,
        request: Option<Key>,
    ) -> Result<(Demand, Option<GraphicsStartupProduct>), BootFault> {
        let mut queue = self.shared.queue.lock().map_err(fault)?;
        queue.demand += 1;
        let priority = Demand(Arc::clone(&self.shared));
        let Some(key) = request else {
            return Ok((priority, None));
        };
        if queue.pending.remove(&key) {
            queue.claimed += 1;
        }
        if queue.active == Some(key) {
            queue.demanded = Some(key);
            queue.joined += 1;
            while queue.active == Some(key) && !queue.stopped {
                queue = self.shared.wake.wait(queue).map_err(fault)?;
            }
            queue.demanded = None;
        }
        let product = queue.ready.remove(&key);
        Ok((priority, product))
    }
}

impl Drop for Demand {
    fn drop(&mut self) {
        let mut queue = self.0.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.demand -= 1;
        drop(queue);
        self.0.wake.notify_all();
    }
}

impl Drop for Inventory {
    fn drop(&mut self) {
        // Change the wait predicate under its mutex to close the cancel/wait
        // race. The child owner reaps a running compiler before join returns.
        let queue = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        self.shared.cancel.store(true, Ordering::Release);
        drop(queue);
        self.shared.wake.notify_all();
        CompilationPermit::wake_waiters();
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            eprintln!("native.startup background stage worker panicked");
        }
    }
}

struct WorkerExit {
    shared: Arc<Shared>,
    started: Instant,
    total: usize,
}

impl Drop for WorkerExit {
    fn drop(&mut self) {
        let mut queue = self.shared.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.active = None;
        queue.stopped = true;
        eprintln!(
            "native.startup background stages total={} cache_hits={} compiled={} unsupported={} failed={} live_claims={} exact_joins={} remaining={} cancelled={} elapsed_ms={}",
            self.total,
            queue.cached,
            queue.compiled,
            queue.unsupported,
            queue.failed,
            queue.claimed,
            queue.joined,
            queue.pending.len(),
            self.shared.cancel.load(Ordering::Acquire),
            self.started.elapsed().as_millis()
        );
        drop(queue);
        self.shared.wake.notify_all();
    }
}
