//! Submit returns after owned admission. One worker realizes accepted lists in
//! order while queue issue and the guest event producers remain independent.
use super::*;
use crate::active::{self, Boot};
use std::sync::{
    OnceLock,
    mpsc::{self, Receiver, SyncSender},
};
use std::thread::JoinHandle;

// Accepted inputs retain their original metadata/resource owners. This is a
// memory bound, independent of display count or physical queue completion.
const MAX_ACCEPTED_SUBMISSIONS: usize = 256;

pub(super) struct Job {
    accepted: guest_commands::Accepted,
    _metadata: metadata::Read,
}

pub(crate) struct Worker {
    sender: SyncSender<Option<Job>>,
    join: Option<JoinHandle<()>>,
    failure: Arc<OnceLock<BootFault>>,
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
        let (sender, receiver) = mpsc::sync_channel(MAX_ACCEPTED_SUBMISSIONS);
        let failure = workers.failure.clone();
        let thread_failure = failure.clone();
        let progress = workers.graphics_progress().clone();
        let owner = device.clone();
        let join = std::thread::Builder::new()
            .name("nvn-prepare".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    drive(boot, owner, receiver)
                }))
                .unwrap_or_else(|_| Err(fault("native NVN preparation worker panicked")));
                if let Err(error) = result {
                    let _ = thread_failure.set(error);
                    progress.stop_guests();
                }
            })
            .map_err(fault)?;
        let mut worker = Self {
            sender,
            join: Some(join),
            failure,
        };
        if device.submissions.set(worker.sender.clone()).is_err() {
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
        let _ = self.sender.send(None);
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
    let sender = device
        .submissions
        .get()
        .ok_or_else(|| fault("native NVN preparation worker is not installed"))?;
    let workers = active::with_rest(|rest| rest.workers.clone());
    workers.wait_host_once(cpu, || {
        let metadata = device.metadata.read()?;
        // Queue reservations and the worker inbox share one authoritative
        // order. The owner is held only across short admission, not realization.
        let _admitting = device
            .admitting
            .lock()
            .map_err(|_| fault("NVN submission admission poisoned"))?;
        let accepted = prepared.admit(device, address)?;
        sender
            .send(Some(Job {
                accepted,
                _metadata: metadata,
            }))
            .map_err(fault)?;
        Ok(())
    })
}

fn drive(
    mut boot: Boot,
    device: SharedDevice,
    receiver: Receiver<Option<Job>>,
) -> Result<(), BootFault> {
    let _active = active::install(&mut boot);
    let mut actor = guest_commands::PreparationActor::new(&device)?;
    while let Ok(Some(job)) = receiver.recv() {
        let Job {
            accepted,
            _metadata,
        } = job;
        // The owned lease was acquired before reservation and guest return.
        // Its drop permits metadata mutation only after all retained readers.
        accepted.issue(device.clone(), &mut actor)?;
    }
    Ok(())
}
