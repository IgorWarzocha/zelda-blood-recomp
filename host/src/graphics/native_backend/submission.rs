//! Submit returns after owned admission. The ready owner polls one context
//! predecessor per queue incarnation and parks only when none can progress.
mod ready;
use super::*;
use crate::{
    active::{self, Boot},
    native_threads::Wake,
};
use std::sync::{
    Condvar, OnceLock,
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc::{self, Receiver, Sender},
};
use std::thread::JoinHandle;

// Accepted inputs retain their original metadata/resource owners. This is a
// memory bound, independent of display count or physical queue completion.
const MAX_ACCEPTED_SUBMISSIONS: usize = 256;

pub(super) struct Job {
    accepted: guest_commands::Accepted,
    _metadata: metadata::Read,
    _credit: Credit,
}

pub(super) enum Message {
    Prepare(Job),
    Drain,
    Cancel,
}

#[derive(Clone)]
pub(super) struct Inbox {
    sender: Sender<Message>,
    frozen: Arc<AtomicBool>,
    wake: Arc<Wake>,
    credits: Arc<Credits>,
    priority_arrival: Option<Arc<AtomicU64>>,
}

impl Inbox {
    fn send(&self, message: Message) -> Result<(), BootFault> {
        let preferred = self.priority_arrival.as_ref().filter(|_| {
            matches!(&message, Message::Prepare(job)
                if job.accepted.queue() == guest_commands::PREFERRED_QUEUE)
        });
        self.sender.send(message).map_err(fault)?;
        if let Some(arrival) = preferred {
            // The job is already readable before requesting a fresh sweep.
            arrival.fetch_add(1, Ordering::Release);
        }
        self.wake.notify();
        Ok(())
    }
}

#[derive(Default)]
struct Credits {
    state: Mutex<(usize, bool)>,
    changed: Condvar,
}

impl Credits {
    fn acquire(self: &Arc<Self>) -> Result<Credit, BootFault> {
        let mut state = self.state.lock().map_err(fault)?;
        state = self
            .changed
            .wait_while(state, |(count, closed)| {
                !*closed && *count == MAX_ACCEPTED_SUBMISSIONS
            })
            .map_err(fault)?;
        if state.1 {
            return Err(fault("native NVN preparation admission closed"));
        }
        state.0 += 1;
        Ok(Credit(self.clone()))
    }

    fn close(&self) {
        self.state.lock().unwrap().1 = true;
        self.changed.notify_all();
    }
}

struct Credit(Arc<Credits>);

impl Drop for Credit {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().0 -= 1;
        self.0.changed.notify_one();
    }
}

pub(crate) struct Worker {
    inbox: Inbox,
    join: Option<JoinHandle<()>>,
    failure: Arc<OnceLock<BootFault>>,
}

impl Owners {
    pub(crate) fn drain_mapped_uploads(&self) -> Result<(), BootFault> {
        self.gpu
            .lock()
            .map_err(fault)?
            .device
            .drain_mapped_uploads()
            .map_err(fault)
    }
}

impl Worker {
    pub(crate) fn start() -> Result<Self, BootFault> {
        let (device, workers, thread) = active::with_rest(|rest| {
            (
                rest.native_graphics.clone(),
                rest.workers.clone(),
                rest.thread,
            )
        });
        let boot = active::fork(thread);
        let (sender, receiver) = mpsc::channel();
        let wake = Arc::<Wake>::default();
        let owner_wake = wake.clone();
        let frozen = Arc::<AtomicBool>::default();
        let owner_frozen = frozen.clone();
        let priority_arrival = (std::env::var("ZELDA_NVN_READY_PREEMPT_QUEUE1").as_deref()
            == Ok("1"))
        .then(Arc::<AtomicU64>::default);
        let owner_arrival = priority_arrival.clone();
        let credits = Arc::<Credits>::default();
        let thread_credits = credits.clone();
        let failure = workers.failure.clone();
        let thread_failure = failure.clone();
        let progress = workers.graphics_progress().clone();
        let owner = device.clone();
        let join = std::thread::Builder::new()
            .name("nvn-prepare".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    drive(
                        boot,
                        owner,
                        receiver,
                        owner_wake,
                        owner_arrival,
                        owner_frozen,
                    )
                }))
                .unwrap_or_else(|_| Err(fault("native NVN preparation worker panicked")));
                thread_credits.close();
                if let Err(error) = result {
                    let _ = thread_failure.set(error);
                    progress.stop_guests();
                }
            })
            .map_err(fault)?;
        let mut worker = Self {
            inbox: Inbox {
                sender,
                frozen,
                wake,
                credits,
                priority_arrival,
            },
            join: Some(join),
            failure,
        };
        if device.submissions.set(worker.inbox.clone()).is_err() {
            worker.stop_and_join(false);
            return Err(fault("native NVN preparation worker already installed"));
        }
        Ok(worker)
    }

    /// After all guest threads return, stop new continuation polls. Existing
    /// pipeline and recording owners stay live until the issuer has joined.
    pub(crate) fn freeze(&self) {
        self.inbox.frozen.store(true, Ordering::Release);
        self.inbox.credits.close();
        self.inbox.wake.notify();
    }

    /// The native issue worker must already be joined. No consumer can turn
    /// an intentional unissued cancellation into a guest completion or fault.
    pub(crate) fn cancel_and_join(mut self) {
        self.stop_and_join(true);
    }

    fn stop_and_join(&mut self, cancel: bool) {
        let Some(join) = self.join.take() else {
            return;
        };
        self.inbox.credits.close();
        if !cancel {
            // Error/unwind fallback keeps the original drain contract while
            // issue may still be alive; only explicit retired issue may cancel.
            self.inbox.frozen.store(false, Ordering::Release);
        }
        let _ = self.inbox.send(if cancel {
            Message::Cancel
        } else {
            Message::Drain
        });
        if join.join().is_err() {
            let _ = self
                .failure
                .set(fault("native NVN preparation worker join failed"));
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop_and_join(false);
    }
}

pub(super) fn accept(
    cpu: &mut cpu::Cpu,
    device: &SharedDevice,
    prepared: guest_commands::Prepared,
    address: u64,
) -> Result<(), BootFault> {
    let inbox = device
        .submissions
        .get()
        .ok_or_else(|| fault("native NVN preparation worker is not installed"))?;
    let workers = active::with_rest(|rest| rest.workers.clone());
    workers.wait_host_once(cpu, || {
        // One credit covers admission, the inbox and the suspended head.
        // Never park under the admission order or a metadata read lease.
        let credit = inbox.credits.acquire()?;
        let metadata = device.metadata.read()?;
        // Queue reservations and the worker inbox share one authoritative
        // order. The owner is held only across short admission, not realization.
        let _admitting = device
            .admitting
            .lock()
            .map_err(|_| fault("NVN submission admission poisoned"))?;
        let accepted = prepared.admit(device, address)?;
        inbox.send(Message::Prepare(Job {
            accepted,
            _metadata: metadata,
            _credit: credit,
        }))
    })
}

fn drive(
    mut boot: Boot,
    device: SharedDevice,
    receiver: Receiver<Message>,
    wake: Arc<Wake>,
    priority_arrival: Option<Arc<AtomicU64>>,
    frozen: Arc<AtomicBool>,
) -> Result<(), BootFault> {
    let _active = active::install(&mut boot);
    let actor = guest_commands::PreparationActor::new(&device, priority_arrival, frozen)?;
    ready::drive(&actor, &device, receiver, &wake)
}
