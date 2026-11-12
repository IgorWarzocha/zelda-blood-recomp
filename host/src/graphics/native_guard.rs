//! Native page faults are serviced without guest TLS or virtual-core handoff.
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use memory::{CpuGuardBroker, CpuGuardFault};
use nvn::native::CpuVisibilityAdmission;

use super::{State, fault};
use crate::fault::BootFault;
use crate::map::SharedSpace;
use crate::native_threads::Wake;

pub(crate) fn start(
    space: &SharedSpace,
    graphics: Arc<Mutex<State>>,
    wake: Arc<Wake>,
    failure: Arc<Mutex<Option<BootFault>>>,
) -> Result<Option<CpuGuardBroker>, BootFault> {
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
    let callback = Arc::new(move |page: CpuGuardFault| {
        publish_page(&graphics, &wake, &failure, page).map_err(|error| format!("{error:?}"))
    });
    let broker = guard.start(callback).map_err(fault)?;
    eprintln!("host: native GPU ownership uses synchronous shmem minor faults + canonical alias");
    Ok(Some(broker))
}

fn publish_page(
    graphics: &Mutex<State>,
    wake: &Wake,
    failure: &Mutex<Option<BootFault>>,
    page: CpuGuardFault,
) -> Result<(), BootFault> {
    let started = Instant::now();
    loop {
        let observed = wake.snapshot();
        if let Some(error) = failure
            .lock()
            .map_err(|_| BootFault::Poisoned {
                what: "guest failure",
            })?
            .clone()
        {
            return Err(error);
        }
        let admission = graphics
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "graphics" })?
            .runtime
            .take_native_gpu_visibility_work(page.address)
            .map_err(fault)?;
        match admission {
            CpuVisibilityAdmission::Ready => return Ok(()),
            CpuVisibilityAdmission::Work(work) => {
                // Neither the frontend, address space, registry nor kernel is
                // locked while actual GPU completion/materialization runs.
                let completion = work.execute();
                graphics
                    .lock()
                    .map_err(|_| BootFault::Poisoned { what: "graphics" })?
                    .runtime
                    .commit_visibility_work(completion)
                    .map_err(fault)?;
                wake.notify();
            }
            CpuVisibilityAdmission::Busy => {
                // A coarse descriptor page can contain a guest semaphore. If
                // its producer requires this faulting core, report the cycle;
                // never break it by resuming with stale canonical bytes.
                let remaining = Duration::from_secs(30)
                    .checked_sub(started.elapsed())
                    .ok_or_else(|| fault(format!("native page visibility stalled: {page:?}")))?;
                wake.wait(observed, Some(remaining));
            }
        }
    }
}
