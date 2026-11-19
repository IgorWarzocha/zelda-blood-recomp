//! Native page faults are serviced without guest TLS or virtual-core handoff.
use super::native_backend::{GuestDevice, SharedDevice, lock_device};
use super::{fault, guest_memory::Resources};
use crate::{fault::BootFault, map::SharedSpace};
use memory::{CpuGuardBroker, CpuGuardProgress};
use std::sync::Arc;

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
