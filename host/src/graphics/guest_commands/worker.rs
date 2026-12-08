//! Background worker pumping queued NVN submissions onto `DirectSubmitter`.
use super::{
    BootFault, fault,
    queue::{PumpStatus, pump_queues},
};
use crate::{
    graphics::{
        Progress,
        native_backend::{SharedDevice, lock_worker_device},
    },
    map::SharedSpace,
    native_threads::Wake,
};
use std::{
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};

pub(crate) struct Worker {
    stop: Arc<AtomicBool>,
    wake: Arc<Wake>,
    join: Option<JoinHandle<()>>,
    failure: Arc<OnceLock<BootFault>>,
}

impl Worker {
    pub(crate) fn start(
        device: SharedDevice,
        space: SharedSpace,
        failure: Arc<OnceLock<BootFault>>,
        progress: Arc<Progress>,
    ) -> Result<Self, BootFault> {
        let wake = lock_worker_device(&device)?.commands.wake.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_wake = wake.clone();
        let thread_stop = stop.clone();
        let thread_failure = failure.clone();
        let join = std::thread::Builder::new()
            .name("nvn-queue-progress".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    drive(&device, &space, &thread_wake, &thread_stop)
                }))
                .unwrap_or_else(|_| Err(fault("native NVN queue worker panicked")));
                if let Err(error) = result {
                    let _ = thread_failure.set(error);
                    progress.stop_guests();
                }
            })
            .map_err(fault)?;
        Ok(Self {
            stop,
            wake,
            join: Some(join),
            failure,
        })
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.wake.notify();
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        let _ = &self.failure;
    }
}

fn drive(
    owner: &SharedDevice,
    space: &SharedSpace,
    wake: &Wake,
    stop: &AtomicBool,
) -> Result<(), BootFault> {
    let mut guest_word_polls = 0u32;
    while !stop.load(Ordering::Acquire) {
        let observed = wake.snapshot();
        let status = {
            let mut guest = lock_worker_device(owner)?;
            let status = match pump_queues(&mut guest, space, Some(owner)) {
                Ok(status) => status,
                Err(BootFault::Stopped { .. }) => {
                    let _ = guest.device.retire();
                    return Ok(());
                }
                Err(err) => return Err(err),
            };
            guest.device.retire().map_err(fault)?;
            status
        };
        if stop.load(Ordering::Acquire) {
            break;
        }
        match status {
            PumpStatus::Yielded => {
                guest_word_polls = 0;
                owner.yield_to_gpu_waiters();
            }
            PumpStatus::Waiting {
                gpu_or_event,
                wait_receipt,
            } => {
                if let Some(receipt) = wait_receipt {
                    guest_word_polls = 0;
                    if wake.snapshot() == observed {
                        let _ = receipt.wait_timeout(200_000);
                    }
                } else {
                    let timeout = if gpu_or_event {
                        guest_word_polls = guest_word_polls.saturating_add(1);
                        match guest_word_polls {
                            1..=2 => Duration::from_micros(150),
                            3..=6 => Duration::from_micros(300),
                            _ => Duration::from_millis(1),
                        }
                    } else {
                        guest_word_polls = 0;
                        Duration::from_millis(1)
                    };
                    wake.wait(observed, Some(timeout));
                }
            }
            PumpStatus::Drained => {
                guest_word_polls = 0;
                wake.wait(observed, None);
            }
        }
    }
    Ok(())
}
