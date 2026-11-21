//! Submit returns after owned admission. One worker realizes accepted lists in
//! order while queue issue and the guest event producers remain independent.
use super::*;
use crate::active::{self, Boot};
use std::sync::{
    OnceLock,
    mpsc::{self, Receiver, SyncSender},
};
use std::thread::JoinHandle;

pub(super) struct Job {
    prepared: guest_commands::Prepared,
    address: u64,
    accepted: SyncSender<Result<(), BootFault>>,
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
        let (sender, receiver) = mpsc::sync_channel(1);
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
    let (accepted, receiver) = mpsc::sync_channel(1);
    // A bounded inbox retains at most one waiting submit. Waiting is only for
    // authoritative admission, with no guest execution grant or SDK guard.
    workers.wait_host_once(cpu, || {
        sender
            .send(Some(Job {
                prepared,
                address,
                accepted,
            }))
            .map_err(fault)?;
        receiver.recv().map_err(|_| {
            workers
                .failure
                .get()
                .cloned()
                .unwrap_or_else(|| fault("native NVN preparation admission stopped"))
        })?
    })
}

fn drive(
    mut boot: Boot,
    device: SharedDevice,
    receiver: Receiver<Option<Job>>,
) -> Result<(), BootFault> {
    let _active = active::install(&mut boot);
    while let Ok(Some(job)) = receiver.recv() {
        let accepted = job.accepted;
        let result = (|| {
            // This worker owns the lease, so no non-Send guard crosses a
            // thread boundary. A later SDK mutation cannot retire or remap the
            // retained submission while its realization is still using it.
            let _metadata = device
                .metadata
                .read()
                .map_err(|_| fault("poisoned NVN metadata admission"))?;
            job.prepared.issue(device.clone(), job.address, || {
                platform::frame_trace::event(
                    "nvn_submit_admitted",
                    format_args!("queue={}", job.address),
                );
                accepted.send(Ok(())).map_err(fault)
            })
        })();
        if let Err(error) = result {
            // Before admission the SDK receives the error. After admission
            // the shared failure owner stops guests and keeps it observable.
            let _ = accepted.try_send(Err(error.clone()));
            return Err(error);
        }
    }
    Ok(())
}
