//! Actual host CPU operands are admitted before SDK or HLE owner loans.
use super::*;

mod recording;
mod sdk;
mod shaders;

pub(super) fn prepare_recorder(cpu: &mut cpu::Cpu, name: &str) -> Result<(), BootFault> {
    recording::prepare(cpu, name)
}

pub(super) fn prepare_sdk(cpu: &mut cpu::Cpu, name: &str) -> Result<(), BootFault> {
    sdk::prepare(cpu, name)?;
    shaders::prepare(cpu, name)
}

/// Call outside state/SDK locks at the original CPU consumer boundary.
/// The consumer still validates and reads or stores its original operands;
/// callers must never retry already performed side effects after admission.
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

/// SVC routing publishes completed registers before its existing checkpoint.
#[track_caller]
pub(crate) fn admit_svc_cpu_ranges(
    pc: u64,
    ranges: &[(u64, u64)],
    writes: bool,
) -> Result<(), BootFault> {
    let wanted = if writes {
        wanted_ranges(&[], ranges)?
    } else {
        wanted_ranges(ranges, &[])?
    };
    if wanted.is_empty() {
        return Ok(());
    }
    trace(&wanted);
    let (space, native, workers) = owners();
    workers.wait_svc_host_once(pc, || publish(&space, &native, wanted))
}

#[track_caller]
fn admit_cpu_access(
    cpu: &mut cpu::Cpu,
    reads: &[(u64, u64)],
    writes: &[(u64, u64)],
) -> Result<(), BootFault> {
    let wanted = wanted_ranges(reads, writes)?;
    if wanted.is_empty() {
        return Ok(());
    }
    cpu.gpu_operand_page = wanted[0].0 / memory::PAGE_SIZE;
    trace(&wanted);
    let (space, native, workers) = owners();
    workers.wait_host_once(cpu, || publish(&space, &native, wanted))
}

fn wanted_ranges(
    reads: &[(u64, u64)],
    writes: &[(u64, u64)],
) -> Result<Vec<(u64, u64)>, BootFault> {
    if reads.is_empty() && writes.is_empty() {
        return Ok(Vec::new());
    }
    active::with_space(|memory| {
        let mut wanted = Vec::new();
        if let Some(guard) = memory.cpu_guard() {
            for (ranges, write) in [(reads, false), (writes, true)] {
                for &(address, bytes) in ranges {
                    if bytes == 0 || address.checked_add(bytes).is_none() {
                        continue;
                    }
                    let at = memory::GuestAddr::new(address);
                    // Invalid operands retain the original consumer's fault order.
                    let accessible = if write {
                        memory.writable(at, bytes)
                    } else {
                        memory.readable(at, bytes)
                    };
                    if accessible && guard.overlaps(address, bytes) {
                        wanted.push((address, bytes));
                    }
                }
            }
        }
        Ok(wanted)
    })
    .map_err(|detail| BootFault::Memory { detail })
}

fn owners() -> (
    crate::map::SharedSpace,
    SharedDevice,
    std::sync::Arc<crate::native_threads::Workers>,
) {
    active::with_rest(|rest| {
        (
            rest.space.clone(),
            rest.native_graphics.clone(),
            rest.workers.clone(),
        )
    })
}

#[track_caller]
fn trace(wanted: &[(u64, u64)]) {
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
}

fn publish(
    space: &crate::map::SharedSpace,
    native: &SharedDevice,
    wanted: Vec<(u64, u64)>,
) -> Result<(), BootFault> {
    for (address, bytes) in wanted {
        let work = {
            let mut gpu = lock_device(native)?;
            let GuestDevice {
                resources, device, ..
            } = &mut *gpu;
            resources.begin_cpu_range(device, space, address, bytes)?
        };
        if let Some(work) = work {
            guest_memory::Resources::finish_cpu_publication(work, native, space, address, bytes)?;
        }
    }
    Ok(())
}

fn array_bytes(raw: u64, limit: usize, stride: u64) -> u64 {
    usize::try_from(raw as i32)
        .ok()
        .filter(|&n| n <= limit)
        .map_or(0, |n| n as u64 * stride)
}

fn slots_bytes(first: u64, count: u64, limit: usize, stride: u64) -> u64 {
    usize::try_from(first as i32)
        .ok()
        .filter(|&n| n <= limit)
        .map_or(0, |first| array_bytes(count, limit - first, stride))
}
