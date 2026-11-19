//! CPU visibility for imported libc copies, matching `nvn_api_core.c::ov_memcpy`.

use host_cb::HostEntry;
use memory::GuestAddr;

use crate::{active, fault::BootFault, graphics::Selection};

#[cfg(feature = "legacy-nvn")]
use crate::graphics::{drive_cpu_access, fault as graphics_fault};

#[cfg(feature = "legacy-nvn")]
const LEGACY: &[HostEntry] = &[HostEntry {
    name: "memcpy",
    function: legacy_copy,
}];

const NATIVE: &[HostEntry] = &[HostEntry {
    name: "memcpy",
    function: native_copy,
}];

pub(crate) fn overrides(selection: Selection) -> &'static [HostEntry] {
    match selection {
        #[cfg(feature = "legacy-nvn")]
        Selection::Legacy => LEGACY,
        Selection::Native => NATIVE,
    }
}

#[cfg(feature = "legacy-nvn")]
extern "C" fn legacy_copy(cpu: *mut cpu::Cpu) {
    copy(cpu, guarded_legacy_copy);
}

extern "C" fn native_copy(cpu: *mut cpu::Cpu) {
    copy(cpu, |_, dst, src, size| {
        checked_copy(dst, src, size).map_err(|detail| BootFault::Memory { detail })
    });
}

fn copy(
    cpu: *mut cpu::Cpu,
    body: impl FnOnce(&mut cpu::Cpu, u64, u64, u64) -> Result<(), BootFault>,
) {
    // SAFETY: native dispatch lends this callback its exclusive live CPU.
    let Some(cpu) = (unsafe { cpu.as_mut() }) else {
        return;
    };
    if active::with_rest(|rest| rest.error.is_some()) {
        return;
    }
    let (dst, src, size) = (cpu.x[0], cpu.x[1], cpu.x[2]);
    let result = body(cpu, dst, src, size);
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

fn checked_copy(dst: u64, src: u64, size: u64) -> Result<(), memory::Error> {
    let space = active::with_rest(|rest| rest.space.clone());
    memory::CpuMemoryCopy::new(space, GuestAddr::new(dst), GuestAddr::new(src), size)?.execute()
}

#[cfg(feature = "legacy-nvn")]
fn guarded_legacy_copy(cpu: &mut cpu::Cpu, dst: u64, src: u64, size: u64) -> Result<(), BootFault> {
    // One reservation for both operands, retained even across the fallback.
    let reservations = active::with_rest(|rest| rest.legacy_graphics().reservations.clone());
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
        .run(|| checked_copy(dst, src, size))
        .map_err(graphics_fault)?
        .map_err(|detail| BootFault::Memory { detail })
}
