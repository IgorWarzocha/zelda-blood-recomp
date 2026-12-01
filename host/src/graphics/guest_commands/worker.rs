//! Drive only queues with a retained suffix. It never owns a virtual core
//! and never waits on the physical device while holding native SDK state.
use super::{
    BootFault, fault,
    schedule::{Advance, Block, pump_one},
};
use crate::{
    graphics::{
        Progress,
        guest_memory::PagePublication,
        native_backend::{SharedDevice, lock_device},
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
        let wake = lock_device(&device)?.commands.wake.clone();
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
    let mut addresses = Vec::new();
    let mut publication: Option<PagePublication> = None;
    let gate = Arc::new(lock_device(owner)?.device.progress_wait().map_err(fault)?);
    let interrupt = gate.clone();
    let _subscription = wake.subscribe_callback(move || interrupt.interrupt());
    let (mut physical_waits, mut word_rechecks) = (0u64, 0u64);
    while !stop.load(Ordering::Acquire) {
        let observed = wake.snapshot();
        if stop.load(Ordering::Acquire) {
            break;
        }
        let mut physical: Option<nvn::HostObservation> = None;
        let mut host_point_pending = false;
        let mut guest_word = false;
        let mut runnable = false;
        addresses.clear();
        {
            let guest = lock_device(owner)?;
            for &address in &guest.commands.pending {
                let queue = guest
                    .commands
                    .queues
                    .get(&address)
                    .ok_or_else(|| fault(("invalid NVN queue", address)))?;
                addresses.push((address, queue.selection()));
            }
        }
        let mut publish = None;
        for (index, (address, selected)) in addresses.iter().enumerate() {
            let advance = {
                let mut guest = lock_device(owner)?;
                if !guest.commands.pending.contains(address)
                    || guest
                        .commands
                        .queues
                        .get(address)
                        .is_none_or(|queue| !queue.selected_by(selected))
                {
                    continue;
                }
                // Returning from pump_one closes the Ready accumulator and its
                // alias/guard/receipt transaction. Independent SDK and image
                // preparation may use their owner before the next queue runs.
                let _owner = platform::frame_trace::Span::begin(
                    "nvn_queue_owner",
                    format_args!("queue={address}"),
                );
                guest.resources.drain_pending_alias_retires();
                pump_one(&mut guest, space, progress, *address)?
            };
            trace_advance(*address, &advance);
            match advance {
                Advance::Runnable => runnable = true,
                Advance::Blocked(Block::Publish(word)) => {
                    publish.get_or_insert((index, word));
                }
                Advance::Blocked(Block::Physical(receipt, _)) => {
                    nominate(&mut physical, receipt.into());
                }
                Advance::Blocked(Block::Observation(receipt, _)) => {
                    host_point_pending |= receipt.producer_position().is_some();
                    nominate(&mut physical, receipt);
                }
                Advance::Blocked(Block::GuestWord(_)) => guest_word = true,
                _ => {}
            }
        }
        if publication.is_none()
            && let Some((index, address)) = publish
        {
            publication = {
                let mut guest = lock_device(owner)?;
                let (queue_address, selected) = &addresses[index];
                if !guest.commands.pending.contains(queue_address)
                    || guest
                        .commands
                        .queues
                        .get(queue_address)
                        .is_none_or(|queue| !queue.selected_by(selected))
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
                lock_device(owner)?
                    .resources
                    .commit_cpu_page(space, ready)?;
                // A changed generation retries only after the original queue
                // and word qualify again. Poll once every sweep so continuous
                // Runnable work cannot starve a ready publication either.
                continue;
            }
        }
        if runnable {
            // A completed physical cut released SDK ownership, not readiness.
            // Requalify original queue owners immediately; no wait or sleep.
            continue;
        }
        // A native CPU store into an ordinary guest event word bypasses
        // SDK notification. Only that predicate needs a bounded recheck.
        let timeout = guest_word.then(|| Duration::from_millis(1));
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
                    ns.min(1_000_000)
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

fn trace_advance(queue: u64, advance: &Advance) {
    let (kind, dependency, origin) = match advance {
        Advance::Complete => return,
        Advance::Runnable => ("runnable", 0, "none"),
        Advance::Blocked(block) => match block {
            Block::Issue(kind, dependency) => (*kind, *dependency, "issue"),
            Block::GuestWord(word) => ("guest-word", *word, "guest-word"),
            Block::Physical(receipt, origin) => ("physical", receipt.value(), *origin),
            Block::Observation(receipt, origin) => ("physical", receipt.value(), *origin),
            Block::Publish(word) => ("cpu-publication", *word, "cpu-publication"),
        },
    };
    platform::frame_trace::event(
        "nvn_prefix_block",
        format_args!(
            "queue={queue} kind={kind} dependency={dependency} origin={origin} source=issue-worker"
        ),
    );
}
