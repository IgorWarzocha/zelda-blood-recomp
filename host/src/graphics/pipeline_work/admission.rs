//! Park unadmitted requests outside the driver workers. The ordered issue
//! head may overtake background discovery, never an already admitted call.
use super::{BootFault, Job as Work, Kind, Wake, fault};
use crate::graphics::guest_shaders;
use platform::memory::{CompilationPermit, DriverAdmission, DriverAdmissionRequest};
use std::{
    collections::VecDeque,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Condvar, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::{self, JoinHandle},
};

fn max_workers() -> usize {
    let cpus = thread::available_parallelism().map_or(1, usize::from);
    cpus.saturating_sub(4).clamp(4, 10)
}

struct Request {
    job: Work,
    admission: DriverAdmissionRequest,
}

impl Request {
    fn id(&self) -> usize {
        self.job.id()
    }
}

type Admitted = (Work, CompilationPermit);

#[derive(Default)]
struct Queue {
    urgent: VecDeque<Request>,
    discovered: VecDeque<Request>,
    selected: Option<(usize, bool, Kind)>,
}

#[derive(Default)]
struct Inbox {
    queue: Mutex<Queue>,
    ready: Condvar,
    stop: AtomicBool,
}

pub(super) struct Pool {
    inbox: Arc<Inbox>,
    ceiling: usize,
    threads: Vec<JoinHandle<()>>,
}

/// Issue priority is independent of the preparation cache owner.
#[derive(Clone, Default)]
pub(in crate::graphics) struct Demand(Arc<OnceLock<Weak<Inbox>>>);

impl Demand {
    pub(in crate::graphics) fn pipeline(&self, pso: usize) {
        if let Some(inbox) = self.0.get().and_then(Weak::upgrade) {
            inbox.demand(pso);
        }
    }
}

impl Pool {
    pub fn start(wake: &Arc<Wake>, demand: &Demand) -> Result<Self, BootFault> {
        let (send, recv) = mpsc::channel::<Admitted>();
        let recv = Arc::new(Mutex::new(recv));
        let mut pool = Self {
            inbox: Arc::default(),
            ceiling: guest_shaders::startup_workers(max_workers()).max(1),
            threads: Vec::new(),
        };
        let _ = demand.0.set(Arc::downgrade(&pool.inbox));
        for i in 0..pool.ceiling {
            let recv = recv.clone();
            let wake = wake.clone();
            let inbox = pool.inbox.clone();
            let worker = thread::Builder::new()
                .name(format!("nvn-native-psos-{i}"))
                .spawn(move || {
                    loop {
                        let Ok((job, permit)) =
                            recv.lock().unwrap_or_else(|e| e.into_inner()).recv()
                        else {
                            break;
                        };
                        let _ = catch_unwind(AssertUnwindSafe(|| {
                            if inbox.stop.load(Ordering::Acquire) {
                                cancel(job, "cancelled_before_driver");
                                drop(permit);
                            } else {
                                // An entered call retains its exact permit until
                                // Vulkan returns; shutdown cannot interrupt it.
                                compile(job, permit);
                            }
                        }));
                        wake.notify();
                    }
                });
            match worker {
                Ok(worker) => pool.threads.push(worker),
                Err(error) => {
                    // No feeder owns the channel yet. Close it before joining
                    // the already started lanes in Pool::drop.
                    drop(send);
                    return Err(fault(error));
                }
            }
        }
        let inbox = pool.inbox.clone();
        let wake = wake.clone();
        let feeder = thread::Builder::new()
            .name("nvn-native-admit".into())
            .spawn(move || {
                let result = catch_unwind(AssertUnwindSafe(|| inbox.dispatch(send, &wake)));
                if result.is_err() {
                    eprintln!("nvn: live native pipeline admission panicked");
                }
                inbox.close();
                wake.notify();
            })
            .map_err(fault)?;
        pool.threads.insert(0, feeder);
        Ok(pool)
    }

    pub fn cancel(&self) {
        self.inbox.close();
    }

    pub fn enqueue(&self, job: Work) -> Result<(), BootFault> {
        let mut queue = self.inbox.queue.lock().unwrap_or_else(|e| e.into_inner());
        if self.inbox.stop.load(Ordering::Acquire) {
            return Err(fault("live native pipeline compiler stopped"));
        }
        let admission = DriverAdmissionRequest::for_pipeline(
            job.words(),
            job.kind().driver(),
            self.ceiling,
            true,
        );
        queue.discovered.push_back(Request { job, admission });
        self.inbox.ready.notify_one();
        Ok(())
    }
}

impl Inbox {
    fn demand(&self, pso: usize) {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        let kind = if let Some((_, urgent, kind)) =
            queue.selected.as_mut().filter(|(id, _, _)| *id == pso)
        {
            *urgent = true;
            *kind
        } else if let Some(index) = queue.discovered.iter().position(|r| r.id() == pso) {
            let request = queue.discovered.remove(index).unwrap();
            let kind = request.job.kind();
            queue.urgent.push_back(request);
            kind
        } else {
            return;
        };
        drop(queue);
        event("issue_priority", pso, kind);
        self.ready.notify_one();
        CompilationPermit::wake_waiters();
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.inbox.close();
        for worker in self.threads.drain(..) {
            if worker.join().is_err() {
                eprintln!("nvn: live native pipeline compiler worker join failed");
            }
        }
    }
}

impl Inbox {
    fn close(&self) {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        self.stop.store(true, Ordering::Release);
        let discovered = std::mem::take(&mut queue.discovered);
        let urgent = std::mem::take(&mut queue.urgent);
        self.ready.notify_all();
        drop(queue);
        // Terminal publication and admission-ticket release run outside the
        // queue owner. Active calls keep their own request and physical credit.
        for request in urgent.into_iter().chain(discovered) {
            cancel(request.job, "cancelled_before_admission");
        }
        CompilationPermit::wake_waiters();
    }

    fn next(&self) -> Option<Request> {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if self.stop.load(Ordering::Acquire) {
                return None;
            }
            let urgent = !queue.urgent.is_empty();
            if let Some(request) = queue
                .urgent
                .pop_front()
                .or_else(|| queue.discovered.pop_front())
            {
                queue.selected = Some((request.id(), urgent, request.job.kind()));
                return Some(request);
            }
            queue = self.ready.wait(queue).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn dispatch(&self, send: mpsc::Sender<Admitted>, wake: &Wake) {
        while let Some(mut request) = self.next() {
            let pso = request.id();
            let kind = request.job.kind();
            event("admission", pso, kind);
            request.admission.set_required(true);
            loop {
                {
                    let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                    if queue.issue_ahead() {
                        queue.park(request);
                        drop(queue);
                        event("admission_yield", pso, kind);
                        break;
                    }
                }
                let error = match request.admission.poll(&self.stop) {
                    Ok(DriverAdmission::Granted(permit)) => {
                        self.clear_selected();
                        if self.stop.load(Ordering::Acquire)
                            || send.send((request.job, permit)).is_err()
                        {
                            return;
                        }
                        break;
                    }
                    Ok(DriverAdmission::Waiting(wait)) => {
                        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
                        if queue.issue_ahead() {
                            queue.park(request);
                            drop(queue);
                            event("admission_yield", pso, kind);
                            break;
                        }
                        drop(queue);
                        if wait.active == 0 && wait.ordered {
                            nvn::Error::DriverAdmission(format!(
                                "live native pipeline PSO cannot fit after active driver work drained: available={} required={}",
                                wait.available_bytes,
                                wait.required_bytes(),
                            ))
                        } else {
                            match request.admission.wait_for_change(&self.stop) {
                                Ok(()) => continue,
                                Err(error) => nvn::Error::DriverAdmission(error.to_string()),
                            }
                        }
                    }
                    Err(error) => nvn::Error::DriverAdmission(error.to_string()),
                };
                self.clear_selected();
                request.job.reject(error);
                event("admission_failed", pso, kind);
                wake.notify();
                break;
            }
        }
    }

    fn clear_selected(&self) {
        self.queue
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .selected = None;
    }
}

impl Queue {
    fn issue_ahead(&self) -> bool {
        !self.selected.unwrap().1 && !self.urgent.is_empty()
    }

    fn park(&mut self, mut request: Request) {
        // Withdraw the displaced ticket, not the request or its reclaim
        // history. The issue head still needs a fresh authoritative poll.
        request.admission.set_required(false);
        self.discovered.push_front(request);
        self.selected = None;
    }
}

fn event(phase: &str, pso: usize, kind: Kind) {
    platform::frame_trace::event(kind.trace(), format_args!("phase={phase} pso={pso}"));
}

fn cancel(job: Work, phase: &str) {
    let pso = job.id();
    let kind = job.kind();
    job.reject(nvn::Error::Invalid(
        "live native pipeline preparation cancelled",
    ));
    event(phase, pso, kind);
}

fn compile(job: Work, mut permit: CompilationPermit) {
    let pso = job.id();
    let kind = job.kind();
    event("driver_start", pso, kind);
    let ready = job.compile();
    platform::frame_trace::event(
        kind.trace(),
        format_args!("phase=published pso={pso} success={ready}"),
    );
    if ready {
        permit.driver_completed();
    }
}
