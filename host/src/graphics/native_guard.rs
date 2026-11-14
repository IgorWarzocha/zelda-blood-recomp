//! Native page faults are serviced without guest TLS or virtual-core handoff.
use std::sync::{Arc, Mutex};

use memory::{CpuGuardBroker, CpuGuardFault, CpuGuardProgress};
use nvn::native::CpuVisibilityAdmission;

use super::{State, fault};
use crate::fault::BootFault;
use crate::map::SharedSpace;
use crate::native_threads::{CallbackSubscription, Wake};

pub(crate) struct NativeGuard {
    // Drop/join accepted broker work before removing its progress subscription.
    _broker: CpuGuardBroker,
    _progress: CallbackSubscription,
}

pub(crate) fn start(
    space: &SharedSpace,
    graphics: Arc<Mutex<State>>,
    wake: Arc<Wake>,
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
    let progress = wake.clone();
    let callback = Arc::new(move |page: CpuGuardFault| {
        publish_page(&graphics, &progress, &failure, page).map_err(|error| format!("{error:?}"))
    });
    let broker = guard.start_progress(callback).map_err(fault)?;
    let target = broker.wake();
    let subscription = wake.subscribe_callback(move || target.notify());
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
    wake: &Arc<Wake>,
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
        .runtime
        .take_native_gpu_visibility_work(page.address)
        .map_err(fault)?;
    match admission {
        CpuVisibilityAdmission::Ready => Ok(CpuGuardProgress::Ready),
        CpuVisibilityAdmission::Busy => Ok(CpuGuardProgress::Pending),
        CpuVisibilityAdmission::Work(work) => {
            let graphics = graphics.clone();
            let wake = wake.clone();
            Ok(CpuGuardProgress::Work(Box::new(move || {
                // Neither the frontend, address space, registry nor kernel is
                // locked while actual GPU completion/materialization runs.
                let completion = work.execute();
                let result = graphics
                    .lock()
                    .map_err(|_| BootFault::Poisoned { what: "graphics" })
                    .and_then(|mut state| {
                        state
                            .runtime
                            .commit_visibility_work(completion)
                            .map_err(fault)
                    });
                wake.notify();
                result.map_err(|error| format!("{error:?}"))
            })))
        }
    }
}
