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
        let task = Box::pin(async move {
            let Job {
                accepted,
                _metadata,
                _credit,
            } = job;
            accepted.issue(device, actor).await
        });
        Self { task, ready, waker }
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
    receiver: Receiver<Option<Job>>,
    wake: &Arc<Wake>,
) -> Result<(), BootFault> {
    let mut queues = BTreeMap::<u32, Queue<'_>>::new();
    let mut failed = HashSet::new();
    let mut stopping = false;
    let mut demand = false;
    loop {
        let observed = wake.snapshot();
        while !stopping {
            match receiver.try_recv() {
                Ok(Some(job)) => {
                    let queue = job.accepted.queue();
                    if !failed.contains(&queue) {
                        queues.entry(queue).or_default().successors.push_back(job);
                    }
                }
                Ok(None) | Err(mpsc::TryRecvError::Disconnected) => stopping = true,
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        if queues.is_empty() {
            if demand {
                actor.end();
                demand = false;
            }
            if stopping {
                return Ok(());
            }
        } else if !demand {
            actor.begin()?;
            demand = true;
        }

        let mut advanced = false;
        let mut empty = Vec::new();
        for (&identity, queue) in &mut queues {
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
