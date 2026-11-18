//! CPU visibility for imported libc copies, matching `nvn_api_core.c::ov_memcpy`.

use host_cb::HostEntry;
use memory::GuestAddr;

use crate::{active, fault::BootFault};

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
    let result = (|| {
        // One admission protects both ranges against not-yet-published GPU
        // work, including tiny copies. Never hold State while waiting/copying.
        let access =
            crate::graphics::reserve_cpu_access(cpu, "memcpy", &[(src, size), (dst, size)])?;
        access
            .run(|| {
                let space = active::with_rest(|rest| rest.space.clone());
                memory::CpuMemoryCopy::new(space, GuestAddr::new(dst), GuestAddr::new(src), size)?
                    .execute()
            })
            .map_err(|detail| BootFault::Graphics {
                detail: format!("{detail:?}"),
            })?
            .map_err(|detail| BootFault::Memory { detail })?;
        cpu.x[0] = dst;
        Ok(())
    })();
    if let Err(error) = result {
        active::with_rest(|rest| {
            if rest.error.is_none() {
                rest.error = Some(error);
            }
        });
    }
}
