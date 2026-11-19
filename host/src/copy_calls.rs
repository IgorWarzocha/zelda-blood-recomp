//! CPU visibility for imported libc copies, matching `nvn_api_core.c::ov_memcpy`.

use host_cb::HostEntry;
use memory::GuestAddr;

use crate::{
    active,
    fault::BootFault,
    graphics::{drive_cpu_access, fault as graphics_fault},
};

pub(crate) const OVERRIDES: &[HostEntry] = &[HostEntry {
    name: "memcpy",
    function: copy,
}];

extern "C" fn copy(cpu: *mut cpu::Cpu) {
    // SAFETY: native dispatch lends this callback its exclusive live CPU.
    let Some(cpu) = (unsafe { cpu.as_mut() }) else {
        return;
    };
    if active::with_rest(|rest| rest.error.is_some()) {
        return;
    }
    let (dst, src, size) = (cpu.x[0], cpu.x[1], cpu.x[2]);
    let result = guest_copy(cpu, dst, src, size);
    if result.is_ok() {
        cpu.x[0] = dst;
    }
    if let Err(error) = result {
        active::with_rest(|rest| {
            if rest.error.is_none() {
                rest.error = Some(error);
            }
        });
    }
}

fn guest_copy(cpu: &mut cpu::Cpu, dst: u64, src: u64, size: u64) -> Result<(), BootFault> {
    let copy = || {
        let space = active::with_rest(|rest| rest.space.clone());
        memory::CpuMemoryCopy::new(space, GuestAddr::new(dst), GuestAddr::new(src), size)?.execute()
    };
    // One reservation for both operands, retained even across the fallback.
    let Some(reservations) = active::with_rest(|rest| {
        rest.legacy_graphics
            .as_ref()
            .map(|legacy| legacy.reservations.clone())
    }) else {
        return copy().map_err(|detail| BootFault::Memory { detail });
    };
    let access = reservations
        .reserve_cpu_copy(dst, src, size)
        .map_err(graphics_fault)?;
    if reservations
        .cpu_access_needs_visibility(&access)
        .map_err(graphics_fault)?
    {
        let shared = reservations
            .try_guarded_copy(&access, dst, src, size)
            .map_err(graphics_fault)?
            .map_err(|detail| BootFault::Memory { detail })?;
        platform::frame_trace::event(
            "cpu_copy_route",
            format_args!(
                "lr={:#x} bytes={size} route={}",
                cpu.x[30],
                if shared { "shared-exact" } else { "visibility" }
            ),
        );
        if shared {
            return Ok(());
        }
        drive_cpu_access(cpu, "memcpy", &access)?;
    }
    access
        .run(copy)
        .map_err(graphics_fault)?
        .map_err(|detail| BootFault::Memory { detail })
}
