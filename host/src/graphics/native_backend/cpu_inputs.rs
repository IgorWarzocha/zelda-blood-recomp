//! Actual host CPU operands are admitted before SDK or HLE owner loans.
use super::*;

/// Call before taking state/SDK locks or producing externally visible effects.
/// The ordinary consumer still validates and reads its original operands.
pub(crate) fn admit_cpu_ranges(cpu: &mut cpu::Cpu, ranges: &[(u64, u64)]) -> Result<(), BootFault> {
    let wanted = active::with_space(|memory| {
        let mut wanted = Vec::new();
        if let Some(guard) = memory.cpu_guard() {
            for &(address, bytes) in ranges {
                // Invalid operands retain the original consumer's fault order.
                if bytes != 0
                    && address.checked_add(bytes).is_some()
                    && memory.readable(memory::GuestAddr::new(address), bytes)
                    && guard.overlaps(address, bytes)
                {
                    wanted.push((address, bytes));
                }
            }
        }
        Ok(wanted)
    })
    .map_err(|detail| BootFault::Memory { detail })?;
    if wanted.is_empty() {
        return Ok(());
    }
    let (space, native, workers) = active::with_rest(|rest| {
        (
            rest.space.clone(),
            rest.native_graphics.clone(),
            rest.workers.clone(),
        )
    });
    cpu.gpu_operand_page = wanted[0].0 / memory::PAGE_SIZE;
    platform::frame_trace::event(
        "nvn_cpu_operand_admission",
        format_args!(
            "ranges={} bytes={}",
            wanted.len(),
            wanted.iter().map(|(_, bytes)| bytes).sum::<u64>()
        ),
    );
    workers.wait_host_once(cpu, || {
        for (address, bytes) in wanted {
            let work = {
                let mut gpu = lock_device(&native)?;
                let GuestDevice {
                    resources, device, ..
                } = &mut *gpu;
                resources.begin_cpu_range(device, &space, address, bytes)?
            };
            if let Some(work) = work {
                guest_memory::Resources::finish_cpu_publication(
                    work, &native, &space, address, bytes,
                )?;
            }
        }
        Ok(())
    })
}
