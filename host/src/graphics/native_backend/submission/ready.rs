//! Independent queues realize concurrently on dedicated per-queue lanes while
//! each single queue stays strictly serialized across its own consecutive submissions.
use super::*;
use std::{
    collections::{BTreeMap, VecDeque},
    future::Future,
    pin::Pin,
    sync::atomic::{AtomicBool, Ordering},
    task::{Context, Poll, Wake as TaskWake, Waker},
};

type Task<'a> = Pin<Box<dyn Future<Output = Result<bool, BootFault>> + 'a>>;

struct Ready {
    wake: Arc<Wake>,
    runnable: AtomicBool,
}

impl TaskWake for Ready {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if !self.runnable.swap(true, Ordering::AcqRel) {
            self.wake.notify();
        }
    }
}

struct Head<'a> {
    task: Task<'a>,
    ready: Arc<Ready>,
    waker: Waker,
    cancellation: guest_commands::Cancellation,
}

impl<'a> Head<'a> {
    fn new(
        job: Job,
        actor: &'a guest_commands::PreparationActor,
        device: SharedDevice,
        wake: &Arc<Wake>,
    ) -> Self {
        let ready = Arc::new(Ready {
            wake: wake.clone(),
            runnable: AtomicBool::new(true),
        });
        let waker = Waker::from(ready.clone());
        let cancellation = job.accepted.cancellation();
        let task = Box::pin(async move {
            let Job {
                accepted,
                _metadata,
                _credit,
            } = job;
            accepted.issue(device, actor).await
        });
        Self {
            task,
            ready,
            waker,
            cancellation,
        }
    }

    fn cancel(self) -> Result<(), BootFault> {
        // Drop/drain original metadata receipts before closing their producer.
        // The actor has already closed compiler admission without joining.
        let Self {
            task, cancellation, ..
        } = self;
        drop(task);
        cancellation.cancel()
    }

    fn poll(&mut self) -> Poll<Result<bool, BootFault>> {
        if self.ready.runnable.swap(false, Ordering::AcqRel) {
            self.task
                .as_mut()
                .poll(&mut Context::from_waker(&self.waker))
        } else {
            Poll::Pending
        }
    }
}

enum LaneMessage {
    Prepare(Job),
    Drain,
    Cancel,
}

struct LaneOutcome {
    heads: usize,
    queued: usize,
    result: Result<(), BootFault>,
}

struct QueueLane {
    sender: Sender<LaneMessage>,
    wake: Arc<Wake>,
    join: JoinHandle<LaneOutcome>,
}

impl QueueLane {
    fn spawn(
        identity: u32,
        actor: guest_commands::PreparationActor,
        device: SharedDevice,
        router_wake: Arc<Wake>,
        fatal: Arc<OnceLock<BootFault>>,
    ) -> Result<Self, BootFault> {
        let thread = active::with_rest(|rest| rest.thread);
        let mut boot = active::fork(thread);
        let (sender, receiver) = mpsc::channel();
        let wake = Arc::<Wake>::default();
        let lane_wake = wake.clone();
        let join = std::thread::Builder::new()
            .name(format!("nvn-prepare-q{identity}"))
            .spawn(move || {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let _active = active::install(&mut boot);
                    drive_lane(&actor, &device, receiver, &lane_wake)
                }))
                .unwrap_or_else(|_| LaneOutcome {
                    heads: 0,
                    queued: 0,
                    result: Err(fault("native NVN queue preparation lane panicked")),
                });
                if let Err(error) = &outcome.result {
                    let _ = fatal.set(error.clone());
                    router_wake.notify();
                }
                outcome
            })
            .map_err(fault)?;
        Ok(Self { sender, wake, join })
    }

    fn send(&self, message: LaneMessage) {
        let _ = self.sender.send(message);
        self.wake.notify();
    }
}

fn drive_lane(
    actor: &guest_commands::PreparationActor,
    device: &SharedDevice,
    receiver: Receiver<LaneMessage>,
    wake: &Arc<Wake>,
) -> LaneOutcome {
    let mut head: Option<Head<'_>> = None;
    let mut successors = VecDeque::<Job>::new();
    let mut failed = false;
    let mut stopping = false;
    loop {
        let observed = wake.snapshot();
        while !stopping {
            match receiver.try_recv() {
                Ok(LaneMessage::Prepare(job)) => {
                    if !failed {
                        successors.push_back(job);
                    }
                }
                Ok(LaneMessage::Cancel) => return cancel_lane(head, successors),
                Ok(LaneMessage::Drain) | Err(mpsc::TryRecvError::Disconnected) => stopping = true,
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        if head.is_none() && successors.is_empty() && stopping {
            return LaneOutcome {
                heads: 0,
                queued: 0,
                result: Ok(()),
            };
        }
        if !stopping && actor.frozen() {
            wake.wait(observed, None);
            continue;
        }
        if head.is_none() {
            head = successors
                .pop_front()
                .map(|job| Head::new(job, actor, device.clone(), wake));
        }
        let mut advanced = false;
        if let Some(current) = &mut head {
            if let Poll::Ready(result) = current.poll() {
                advanced = true;
                head = None;
                match result {
                    Ok(true) => {}
                    Ok(false) => {
                        // Issue, not realization, observes the ordered fault.
                        // Never realize a suffix against a failed context.
                        failed = true;
                        successors.clear();
                    }
                    Err(error) => {
                        return LaneOutcome {
                            heads: 0,
                            queued: 0,
                            result: Err(error),
                        };
                    }
                }
            }
        }
        if !advanced {
            wake.wait(observed, None);
        }
    }
}

fn cancel_lane(head: Option<Head<'_>>, successors: VecDeque<Job>) -> LaneOutcome {
    let mut failure = None;
    let mut heads = 0usize;
    let mut queued = 0usize;
    if let Some(head) = head {
        heads = 1;
        if let Err(error) = head.cancel() {
            failure.get_or_insert(error);
        }
    }
    for job in successors {
        queued += 1;
        let cancellation = job.accepted.cancellation();
        drop(job);
        if let Err(error) = cancellation.cancel() {
            failure.get_or_insert(error);
        }
    }
    LaneOutcome {
        heads,
        queued,
        result: failure.map_or(Ok(()), Err),
    }
}

pub(super) fn drive(
    actor: &guest_commands::PreparationActor,
    device: &SharedDevice,
    receiver: Receiver<Message>,
    wake: &Arc<Wake>,
) -> Result<(), BootFault> {
    let mut lanes = BTreeMap::<u32, QueueLane>::new();
    let fatal = Arc::new(OnceLock::<BootFault>::new());
    loop {
        let observed = wake.snapshot();
        loop {
            match receiver.try_recv() {
                Ok(Message::Prepare(job)) => {
                    let identity = job.accepted.queue();
                    let lane = match lanes.entry(identity) {
                        std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                        std::collections::btree_map::Entry::Vacant(entry) => {
                            let lane = QueueLane::spawn(
                                identity,
                                actor.clone(),
                                device.clone(),
                                wake.clone(),
                                fatal.clone(),
                            )?;
                            entry.insert(lane)
                        }
                    };
                    lane.send(LaneMessage::Prepare(job));
                }
                Ok(Message::Cancel) => return cancel_all(actor, lanes),
                Ok(Message::Drain) | Err(mpsc::TryRecvError::Disconnected) => {
                    return drain_all(lanes, &fatal);
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        if let Some(error) = fatal.get().cloned() {
            let _ = cancel_all(actor, lanes);
            return Err(error);
        }
        wake.wait(observed, None);
    }
}

fn drain_all(
    lanes: BTreeMap<u32, QueueLane>,
    fatal: &OnceLock<BootFault>,
) -> Result<(), BootFault> {
    for lane in lanes.values() {
        lane.send(LaneMessage::Drain);
    }
    let mut failure = fatal.get().cloned();
    for lane in lanes.into_values() {
        match lane.join.join() {
            Ok(outcome) => {
                if let Err(error) = outcome.result {
                    failure.get_or_insert(error);
                }
            }
            Err(_) => {
                failure.get_or_insert(fault("native NVN queue preparation lane join failed"));
            }
        }
    }
    failure.map_or(Ok(()), Err)
}

fn cancel_all(
    actor: &guest_commands::PreparationActor,
    lanes: BTreeMap<u32, QueueLane>,
) -> Result<(), BootFault> {
    actor.cancel();
    for lane in lanes.values() {
        lane.send(LaneMessage::Cancel);
    }
    let mut failure = None;
    let (mut heads, mut queued) = (0usize, 0usize);
    for lane in lanes.into_values() {
        match lane.join.join() {
            Ok(outcome) => {
                heads += outcome.heads;
                queued += outcome.queued;
                if let Err(error) = outcome.result {
                    failure.get_or_insert(error);
                }
            }
            Err(_) => {
                failure.get_or_insert(fault("native NVN queue preparation lane join failed"));
            }
        }
    }
    eprintln!("host.shutdown phase=preparation-cancelled heads={heads} queued={queued}");
    failure.map_or(Ok(()), Err)
}
