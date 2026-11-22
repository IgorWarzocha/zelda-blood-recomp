//! Actual host CPU operands are admitted before SDK or HLE owner loans.
use super::*;

/// Call before taking state/SDK locks or producing externally visible effects.
/// The ordinary consumer still validates and reads its original operands.
#[track_caller]
pub(crate) fn admit_cpu_ranges(cpu: &mut cpu::Cpu, ranges: &[(u64, u64)]) -> Result<(), BootFault> {
    admit_cpu_access(cpu, ranges, &[])
}

#[track_caller]
pub(crate) fn admit_cpu_write_ranges(
    cpu: &mut cpu::Cpu,
    ranges: &[(u64, u64)],
) -> Result<(), BootFault> {
    admit_cpu_access(cpu, &[], ranges)
}

#[track_caller]
fn admit_cpu_access(
    cpu: &mut cpu::Cpu,
    reads: &[(u64, u64)],
    writes: &[(u64, u64)],
) -> Result<(), BootFault> {
    if reads.is_empty() && writes.is_empty() {
        return Ok(());
    }
    let wanted = active::with_space(|memory| {
        let mut wanted = Vec::new();
        if let Some(guard) = memory.cpu_guard() {
            for (ranges, write) in [(reads, false), (writes, true)] {
                for &(address, bytes) in ranges {
                    // Invalid operands retain the original consumer's fault order.
                    let at = memory::GuestAddr::new(address);
                    let accessible = if write {
                        memory.writable(at, bytes)
                    } else {
                        memory.readable(at, bytes)
                    };
                    if bytes != 0
                        && address.checked_add(bytes).is_some()
                        && accessible
                        && guard.overlaps(address, bytes)
                    {
                        wanted.push((address, bytes));
                    }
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
    if platform::frame_trace::event_enabled("nvn_cpu_operand_admission") {
        platform::frame_trace::event(
            "nvn_cpu_operand_admission",
            format_args!(
                "caller={} ranges={} bytes={}",
                std::panic::Location::caller(),
                wanted.len(),
                wanted.iter().map(|(_, bytes)| bytes).sum::<u64>()
            ),
        );
    }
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
