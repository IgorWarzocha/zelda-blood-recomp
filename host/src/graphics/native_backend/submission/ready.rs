//! Cooperative continuations own retained inputs, not the shared caches.
//! A batch's producer wakes the exact runnable head (or the inbox wakes us
//! for a newly accepted head). No polling timeout or whole-window join.
use super::*;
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
        while !stopping {
            match receiver.try_recv() {
                Ok(Message::Prepare(job)) => {
                    let identity = job.accepted.queue();
                    if !failed.contains(&identity) {
                        queues
                            .entry(identity)
                            .or_default()
                            .successors
                            .push_back(job);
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
        for (&identity, queue) in &mut queues {
            if actor.frozen() {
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
                }
            }
            if queue.head.is_none() && queue.successors.is_empty() {
                empty.push(identity);
            }
        }
        for identity in empty {
            queues.remove(&identity);
        }
        if !advanced {
            wake.wait(observed, None);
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
