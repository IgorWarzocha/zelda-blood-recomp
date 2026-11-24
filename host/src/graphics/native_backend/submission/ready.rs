//! Cooperative continuations own retained inputs, not the shared caches.
//! A batch's producer wakes the exact runnable head (or the inbox wakes us
//! for a newly accepted head). No polling timeout or whole-window join.
use super::*;
use guest_commands::prefix_trace as trace;
use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    future::Future,
    pin::Pin,
    sync::atomic::{AtomicBool, Ordering},
    task::{Context, Poll, Wake as TaskWake, Waker},
};

type Task<'a> = Pin<Box<dyn Future<Output = Result<bool, BootFault>> + 'a>>;

struct Ready {
    wake: Arc<Wake>,
    runnable: AtomicBool,
    reservation: Option<usize>,
}

impl TaskWake for Ready {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        if !self.runnable.swap(true, Ordering::AcqRel) {
            if let Some(reservation) = self.reservation {
                trace::event(format_args!("edge=runnable reservation={reservation}"));
            }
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
        let reservation =
            trace::tracks(job.accepted.queue()).then(|| job.accepted.reservation_key());
        let ready = Arc::new(Ready {
            wake: wake.clone(),
            runnable: AtomicBool::new(true),
            reservation,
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
            let reservation = self.ready.reservation.filter(|_| trace::active());
            if let Some(reservation) = reservation {
                trace::event(format_args!("edge=poll-start reservation={reservation}"));
            }
            let result = self
                .task
                .as_mut()
                .poll(&mut Context::from_waker(&self.waker));
            if let Some(reservation) = reservation {
                let status = match &result {
                    Poll::Pending => "pending",
                    Poll::Ready(Ok(true)) => "complete",
                    Poll::Ready(_) => "failed",
                };
                trace::event(format_args!(
                    "edge=poll-end reservation={reservation} status={status} runnable={}",
                    self.ready.runnable.load(Ordering::Acquire),
                ));
            }
            result
        } else {
            Poll::Pending
        }
    }
}

#[derive(Default)]
struct Queue<'a> {
    head: Option<Head<'a>>,
    successors: VecDeque<Job>,
}

pub(super) fn drive(
    actor: &guest_commands::PreparationActor,
    device: &SharedDevice,
    receiver: Receiver<Message>,
    wake: &Arc<Wake>,
) -> Result<(), BootFault> {
    let mut queues = BTreeMap::<u32, Queue<'_>>::new();
    let mut failed = HashSet::new();
    let mut stopping = false;
    loop {
        let observed = wake.snapshot();
        // This snapshot precedes the inbox drain: an admission arriving after
        // it can interrupt a lower head, even if that head is in a long poll.
        actor.observe_arrivals();
        while !stopping {
            match receiver.try_recv() {
                Ok(Message::Prepare(job)) => {
                    let identity = job.accepted.queue();
                    if !failed.contains(&identity) {
                        let queue = queues.entry(identity).or_default();
                        if trace::tracks(identity) && trace::active() {
                            let predecessor = queue
                                .successors
                                .back()
                                .map(|job| job.accepted.reservation_key())
                                .or_else(|| queue.head.as_ref()?.ready.reservation);
                            trace::event(format_args!(
                                "edge=realization-inbox queue_identity={identity} reservation={} predecessor={predecessor:?}",
                                job.accepted.reservation_key(),
                            ));
                        }
                        queue.successors.push_back(job);
                    }
                }
                Ok(Message::Cancel) => return cancel(actor, queues),
                Ok(Message::Drain) | Err(mpsc::TryRecvError::Disconnected) => stopping = true,
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        if queues.is_empty() && stopping {
            return Ok(());
        }

        if !stopping && actor.frozen() {
            // Freeze retains heads and original PSOs until the issuer joins.
            // Cancellation is a later explicit message, never a readiness edge.
            wake.wait(observed, None);
            continue;
        }

        let mut advanced = false;
        let mut empty = Vec::new();
        let mut park_reservation = None;
        for (&identity, queue) in &mut queues {
            if actor.preempt(identity) {
                break;
            }
            if queue.head.is_none() {
                queue.head = queue
                    .successors
                    .pop_front()
                    .map(|job| Head::new(job, actor, device.clone(), wake));
            }
            if let Some(head) = &mut queue.head {
                if let Poll::Ready(result) = head.poll() {
                    advanced = true;
                    queue.head = None;
                    if !result? {
                        // Issue, not realization, observes the ordered fault.
                        // Never realize a suffix against a failed context.
                        failed.insert(identity);
                        queue.successors.clear();
                    }
                } else if head.ready.reservation.is_some() && trace::active() {
                    park_reservation = head.ready.reservation;
                }
            }
            if queue.head.is_none() && queue.successors.is_empty() {
                empty.push(identity);
            }
        }
        for identity in empty {
            queues.remove(&identity);
        }
        if actor.has_arrival() {
            continue;
        }
        if !advanced {
            if let Some(reservation) = park_reservation {
                let start_ns = platform::frame_trace::now_ns();
                let registered = wake.wait_registered(observed, None);
                trace::event(format_args!(
                    "edge=park-return reservation={reservation} start_ns={start_ns} registered={registered}"
                ));
            } else {
                wake.wait(observed, None);
            }
        }
    }
}

fn cancel(
    actor: &guest_commands::PreparationActor,
    queues: BTreeMap<u32, Queue<'_>>,
) -> Result<(), BootFault> {
    actor.cancel();
    let mut failure = None;
    let (mut heads, mut queued) = (0usize, 0usize);
    for queue in queues.into_values() {
        if let Some(head) = queue.head {
            heads += 1;
            if let Err(error) = head.cancel() {
                failure.get_or_insert(error);
            }
        }
        for job in queue.successors {
            queued += 1;
            let cancellation = job.accepted.cancellation();
            drop(job);
            if let Err(error) = cancellation.cancel() {
                failure.get_or_insert(error);
            }
        }
    }
    eprintln!("host.shutdown phase=preparation-cancelled heads={heads} queued={queued}");
    failure.map_or(Ok(()), Err)
}
