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
            admit_native_page(&space, &device, page).map_err(|error| error.to_string())
        }))
        .map_err(fault)?;
    eprintln!("host: native NVN broker protects CPU-visible GPU writes");
    Ok(Some(broker))
}

fn admit_native_page(
    space: &SharedSpace,
    native: &SharedDevice,
    page: memory::CpuGuardFault,
) -> Result<CpuGuardProgress, BootFault> {
    let address = page.address;
    let _admit = platform::frame_trace::Span::begin(
        "nvn_native_page_admit",
        format_args!(
            "page={address} generation={} write={} fault_tid={} max_bytes={}",
            page.generation, page.write, page.tid, page.max_bytes
        ),
    );
    let (work, bytes) = {
        let mut guest = lock_device(native)?;
        let GuestDevice {
            device, resources, ..
        } = &mut *guest;
        resources.begin_cpu_fault(device, page)?
    };
    let Some(work) = work else {
        return Ok(CpuGuardProgress::Ready);
    };
    if platform::frame_trace::event_enabled("nvn_fault_site") {
        let site = std::fs::read_to_string(format!("/proc/self/task/{}/syscall", page.tid))
            .ok()
            .and_then(|s| {
                u64::from_str_radix(s.split_whitespace().last()?.strip_prefix("0x")?, 16).ok()
            })
            .and_then(|pc| {
                let module = platform::host::module_of(platform::Address::from_raw(pc)).ok()??;
                Some((module.name, pc.checked_sub(module.base.raw())?))
            });
        platform::frame_trace::event(
            "nvn_fault_site",
            format_args!(
                "page={address} offset={} write={} tid={} site={site:?}",
                page.offset, page.write, page.tid
            ),
        );
    }
    let space = space.clone();
    let device = native.clone();
    Ok(CpuGuardProgress::Work(Box::new(move || {
        let _work = platform::frame_trace::Span::begin(
            "nvn_native_page_publish",
            format_args!(
                "page={address} generation={} fault_tid={} bytes={bytes}",
                page.generation, page.tid
            ),
        );
        // Neighbouring pages are optional. Publish every still-current result,
        // but a changed neighbour must not extend this instruction's mandatory
        // wait: retry only the original faulting page if any receipt changed.
        Resources::finish_cpu_publication(work, &device, &space, address, 1)
            .map_err(|error| error.to_string())
    })))
}
