//! Submit returns after owned admission. The ready owner polls one context
//! predecessor per queue incarnation and parks only when none can progress.
mod credits;
mod ready;
use super::*;
use credits::{Credit, Credits};
use crate::{
    active::{self, Boot},
    native_threads::Wake,
};
use std::sync::{
    OnceLock,
    atomic::{AtomicU64, Ordering},
    mpsc::{self, Receiver, Sender},
};
use std::thread::JoinHandle;

pub(super) struct Job {
    accepted: guest_commands::Accepted,
    _metadata: metadata::Read,
    _credit: Credit,
}

#[derive(Clone)]
pub(super) struct Inbox {
    sender: Sender<Option<Job>>,
    wake: Arc<Wake>,
    credits: Arc<Credits>,
    priority_arrival: Option<Arc<AtomicU64>>,
}

impl Inbox {
    fn send(&self, job: Option<Job>) -> Result<(), BootFault> {
        let preferred = self.priority_arrival.as_ref().filter(|_| {
            job.as_ref()
                .is_some_and(|job| job.accepted.queue() == guest_commands::PREFERRED_QUEUE)
        });
        self.sender.send(job).map_err(fault)?;
        if let Some(arrival) = preferred {
            // The job is already readable before requesting a fresh sweep.
            arrival.fetch_add(1, Ordering::Release);
        }
        self.wake.notify();
        Ok(())
    }
}

pub(crate) struct Worker {
    owner: SharedDevice,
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
        let priority_arrival = (std::env::var("ZELDA_NVN_READY_PREEMPT_QUEUE1").as_deref()
            == Ok("1"))
        .then(Arc::<AtomicU64>::default);
        let owner_arrival = priority_arrival.clone();
        let renderer = lock_device(&device)?.renderer.retained_device();
        let credits = Arc::new(Credits::new(renderer));
        let thread_credits = credits.clone();
        let failure = workers.failure.clone();
        let thread_failure = failure.clone();
        let progress = workers.graphics_progress().clone();
        let owner = device.clone();
        let join = std::thread::Builder::new()
            .name("nvn-prepare".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    drive(boot, owner, receiver, owner_wake, owner_arrival)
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
            owner: device.clone(),
            inbox: Inbox {
                sender,
                wake,
                credits,
                priority_arrival,
            },
            join: Some(join),
            failure,
        };
        if device.submissions.set(worker.inbox.clone()).is_err() {
            worker.stop_and_join();
            return Err(fault("native NVN preparation worker already installed"));
        }
        Ok(worker)
    }

    fn stop_and_join(&mut self) {
        let Some(join) = self.join.take() else {
            return;
        };
        // Keep issue and page-publication services alive until accepted work
        // has either finished or reported its original failure.
        {
            // Closing and the stop marker share the same order as reservation
            // acceptance and inbox publication. An admitted Job cannot land
            // after the stop marker and leave an unserviced queue reservation.
            let _admitting = self.owner.admitting.lock().unwrap_or_else(|e| e.into_inner());
            self.inbox.credits.close();
            let _ = self.inbox.send(None);
        }
        if join.join().is_err() {
            let _ = self
                .failure
                .set(fault("native NVN preparation worker join failed"));
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop_and_join();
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
        let mut prepared = prepared;
        let mut request = None;
        loop {
            inbox.credits.refresh_if_due()?;
            let waiter = {
                let metadata = device.metadata.read()?;
                // Queue reservations and the worker inbox share one authoritative
                // order. The owner is held only across short admission.
                let _admitting = device
                    .admitting
                    .lock()
                    .map_err(|_| fault("NVN submission admission poisoned"))?;
                match prepared.admit(device, address, |identity| {
                    inbox.credits.request(identity, request.take())
                })? {
                    guest_commands::Admission::Accepted(accepted, credit) => {
                        return inbox.send(Some(Job {
                            accepted,
                            _metadata: metadata,
                            _credit: credit,
                        }));
                    }
                    guest_commands::Admission::Pending(input, waiter) => {
                        prepared = input;
                        waiter
                    }
                }
            };
            // The original queue identity owns this request. Neither the
            // admission order, device owner nor a metadata lease survives here.
            waiter.wait_ready()?;
            request = Some(waiter);
        }
    })
}

fn drive(
    mut boot: Boot,
    device: SharedDevice,
    receiver: Receiver<Option<Job>>,
    wake: Arc<Wake>,
    priority_arrival: Option<Arc<AtomicU64>>,
) -> Result<(), BootFault> {
    let _active = active::install(&mut boot);
    let actor = guest_commands::PreparationActor::new(&device, priority_arrival)?;
    ready::drive(&actor, &device, receiver, &wake)
}
