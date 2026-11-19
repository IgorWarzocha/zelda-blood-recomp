//! Native page faults are serviced without guest TLS or virtual-core handoff.
use std::sync::{Arc, Mutex};

use memory::{CpuGuardBroker, CpuGuardFault, CpuGuardProgress};
use nvn_old::native::CpuVisibilityAdmission;

use super::native_backend::{GuestDevice, SharedDevice, lock_device};
use super::{Progress, State, fault, guest_memory::Resources, visibility};
use crate::fault::BootFault;
use crate::map::SharedSpace;
use crate::native_threads::CallbackSubscription;

pub(crate) struct NativeGuard {
    // Drop/join accepted broker work before removing its progress subscription.
    _broker: CpuGuardBroker,
    _progress: CallbackSubscription,
}

pub(crate) fn start_native(
    space: SharedSpace,
    device: SharedDevice,
) -> Result<Option<CpuGuardBroker>, BootFault> {
    let guard = space
        .lock()
        .map_err(|_| BootFault::Poisoned { what: "memory" })?
        .cpu_guard();
    let Some(guard) = guard else {
        eprintln!("host: native NVN CPU page guards unavailable");
        return Ok(None);
    };
    let broker = guard
        .start_progress(Arc::new(move |page| {
            admit_native_page(&space, &device, page.address).map_err(|error| error.to_string())
        }))
        .map_err(fault)?;
    eprintln!("host: native NVN broker protects CPU-visible GPU writes");
    Ok(Some(broker))
}

fn admit_native_page(
    space: &SharedSpace,
    native: &SharedDevice,
    address: u64,
) -> Result<CpuGuardProgress, BootFault> {
    let work = {
        let mut guest = lock_device(native)?;
        let GuestDevice {
            device, resources, ..
        } = &mut *guest;
        resources.begin_cpu_page(device, space, address)?
    };
    let Some(work) = work else {
        return Ok(CpuGuardProgress::Ready);
    };
    let space = space.clone();
    let device = native.clone();
    Ok(CpuGuardProgress::Work(Box::new(move || {
        Resources::finish_cpu_publication(work, &device, &space, address, 1)
            .map_err(|error| error.to_string())
    })))
}

pub(crate) fn start(
    space: &SharedSpace,
    graphics: Arc<Mutex<State>>,
    progress: Arc<Progress>,
    failure: Arc<Mutex<Option<BootFault>>>,
) -> Result<Option<NativeGuard>, BootFault> {
    let guard = space
        .lock()
        .map_err(|_| BootFault::Poisoned { what: "memory" })?
        .cpu_guard();
    let Some(guard) = guard else {
        eprintln!(
            "host: native GPU ownership guards unavailable; resident guarded path cannot activate"
        );
        return Ok(None);
    };
    let publish_progress = progress.clone();
    let callback = Arc::new(move |page: CpuGuardFault| {
        publish_page(&graphics, &publish_progress, &failure, page)
            .map_err(|error| format!("{error:?}"))
    });
    let broker = guard.start_progress(callback).map_err(fault)?;
    let target = broker.wake();
    let subscription = progress
        .visibility
        .subscribe_callback(move || target.notify());
    // Close the interval between starting admission and installing forwarding.
    broker.wake().notify();
    eprintln!("host: native GPU ownership uses synchronous shmem minor faults + canonical alias");
    Ok(Some(NativeGuard {
        _broker: broker,
        _progress: subscription,
    }))
}

fn publish_page(
    graphics: &Arc<Mutex<State>>,
    progress: &Arc<Progress>,
    failure: &Mutex<Option<BootFault>>,
    page: CpuGuardFault,
) -> Result<CpuGuardProgress, BootFault> {
    if let Some(error) = failure
        .lock()
        .map_err(|_| BootFault::Poisoned {
            what: "guest failure",
        })?
        .clone()
    {
        return Err(error);
    }
    // Only admission holds the frontend. An ordinary metadata unlock does not
    // publish progress, so lock contention cannot safely become Pending here.
    let admission = graphics
        .lock()
        .map_err(|_| BootFault::Poisoned { what: "graphics" })?
        .legacy()
        .take_native_gpu_visibility_work(page.address)
        .map_err(fault)?;
    match admission {
        CpuVisibilityAdmission::Ready => Ok(CpuGuardProgress::Ready),
        CpuVisibilityAdmission::Busy => Ok(CpuGuardProgress::Pending),
        CpuVisibilityAdmission::Release(_) => Err(fault(nvn_old::native::Error::Argument)),
        CpuVisibilityAdmission::Work(work) => {
            let graphics = graphics.clone();
            let progress = progress.clone();
            Ok(CpuGuardProgress::Work(Box::new(move || {
                // Neither the frontend, address space, registry nor kernel is
                // locked while actual GPU completion/materialization runs.
                let completion = work.execute();
                visibility::commit(&graphics, &progress, completion, fault, |_| Ok(()))
                    .map_err(|error| format!("{error:?}"))
            })))
        }
    }
}
