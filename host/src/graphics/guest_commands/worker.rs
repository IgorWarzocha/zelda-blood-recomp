//! Drive only queues with a retained suffix. It never owns a virtual core
//! and never waits on the physical device while holding native SDK state.
use super::{BootFault, fault, schedule::pump_batch};
use crate::{
    graphics::{
        Progress,
        guest_memory::PagePublication,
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
                    drive(&device, &space, &progress, &thread_wake, &thread_stop)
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

    pub(crate) fn stop_and_join(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.wake.notify();
        if self.join.take().is_some_and(|join| join.join().is_err()) {
            let _ = self
                .failure
                .set(fault("native NVN queue worker join failed"));
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

fn drive(
    owner: &SharedDevice,
    space: &SharedSpace,
    progress: &Progress,
    wake: &Arc<Wake>,
    stop: &AtomicBool,
) -> Result<(), BootFault> {
    let mut publication: Option<PagePublication> = None;
    let gate = Arc::new(
        lock_worker_device(owner)?
            .device
            .progress_wait()
            .map_err(fault)?,
    );
    let interrupt = gate.clone();
    let _subscription = wake.subscribe_callback(move || interrupt.interrupt());
    let (mut physical_waits, mut word_rechecks) = (0u64, 0u64);
    let mut guest_word_polls = 0u32;
    while !stop.load(Ordering::Acquire) {
        let observed = wake.snapshot();
        if stop.load(Ordering::Acquire) {
            break;
        }
        let sweep = {
            let mut guest = lock_worker_device(owner)?;
            let _owner = platform::frame_trace::Span::begin(
                "nvn_queue_owner",
                format_args!("queues={}", guest.commands.pending.len()),
            );
            guest.resources.drain_pending_alias_retires();
            pump_batch(&mut guest, space, progress, || owner.has_gpu_waiters())?
        };
        if (sweep.runnable || sweep.publish.is_some() || publication.is_some())
            && owner.has_gpu_waiters()
        {
            owner.yield_to_gpu_waiters();
        }
        let mut physical = sweep.physical;
        let mut host_point_pending = sweep.host_point_pending;
        let guest_word = sweep.guest_word;
        let runnable = sweep.runnable;
        if publication.is_none()
            && let Some((queue_address, selected, address)) = sweep.publish
        {
            publication = {
                let mut guest = lock_worker_device(owner)?;
                if !guest.commands.pending.contains(&queue_address)
                    || guest
                        .commands
                        .queues
                        .get(&queue_address)
                        .is_none_or(|queue| !queue.selected_by(&selected))
                {
                    None
                } else {
                    let crate::graphics::native_backend::GuestDevice {
                        resources, device, ..
                    } = &mut *guest;
                    let work = resources.begin_cpu_range(device, space, address, 4)?;
                    if work.is_none() {
                        // Another CPU publication can have completed between
                        // queue advances. Only an actually released guard makes
                        // the old request stale; an armed ownerless word faults.
                        let memory = space
                            .lock()
                            .map_err(|_| fault("guest address space lock poisoned"))?;
                        if memory
                            .cpu_guard()
                            .is_some_and(|guard| guard.overlaps(address, 4))
                        {
                            return Err(fault("NVN event guard has no publication owner"));
                        }
                    }
                    work
                }
            };
            if publication.is_none() {
                // Re-observe a retired request instead of parking on its old
                // queue snapshot. An armed ownerless word was rejected above.
                continue;
            }
        }
        if let Some(pending) = publication.as_ref() {
            if let Some(receipt) = pending.pending_native_receipt()? {
                host_point_pending |= receipt.producer_position().is_some();
                nominate(&mut physical, receipt);
            } else {
                // Every receipt is already complete. Never enter the blocking
                // finish_scopes retry loop while another queue is Runnable.
                let ready = publication.take().unwrap().finish()?;
                lock_worker_device(owner)?
                    .resources
                    .commit_cpu_page(space, ready)?;
                // A changed generation retries only after the original queue
                // and word qualify again. Poll once every sweep so continuous
                // Runnable work cannot starve a ready publication either.
                continue;
            }
        }
        if runnable {
            // A completed physical cut or waiter yield released SDK ownership,
            // not readiness. Requalify original queue owners immediately.
            guest_word_polls = 0;
            continue;
        }
        // Only an ordinary non-device-signaled guest event word needs a bounded
        // recheck; inter-queue device-signaled words wake on submit/signal.
        // Start with short adaptive intervals (50-100 us) so guest CPU writes
        // wake nvn-queue-progress promptly instead of burning 1 ms per wait.
        let timeout = if guest_word {
            guest_word_polls = guest_word_polls.saturating_add(1);
            Some(match guest_word_polls {
                1..=2 => Duration::from_micros(150),
                3..=6 => Duration::from_micros(300),
                _ => Duration::from_millis(1),
            })
        } else {
            guest_word_polls = 0;
            None
        };
        word_rechecks += u64::from(guest_word);
        if let Some(receipt) = physical {
            let _park = platform::frame_trace::Span::begin(
                "nvn_gpu_park",
                format_args!("value={} word={guest_word}", receipt.value()),
            );
            physical_waits += 1;
            let ns = timeout.map_or(u64::MAX, |t| t.as_nanos() as u64);
            gate.wait_observation(
                &receipt,
                || wake.snapshot() != observed,
                if host_point_pending {
                    ns.min(250_000)
                } else {
                    ns
                },
            )
            .map_err(fault)?;
        } else {
            let _park = platform::frame_trace::Span::begin(
                "nvn_host_park",
                format_args!("word={guest_word}"),
            );
            wake.wait(observed, timeout);
        }
    }
    eprintln!(
        "nvn: queue progress interruptible GPU waits={physical_waits} native word recheck arms={word_rechecks}"
    );
    Ok(())
}

fn nominate(current: &mut Option<nvn::HostObservation>, receipt: nvn::HostObservation) {
    if current
        .as_ref()
        .is_none_or(|prior| receipt.same_timeline(prior) && receipt.precedes(prior))
    {
        *current = Some(receipt);
    }
}
