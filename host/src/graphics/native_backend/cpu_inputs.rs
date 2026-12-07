//! Actual host CPU operands are admitted before SDK or HLE owner loans.
use super::*;

mod recording;
mod sdk;
mod shaders;

pub(crate) use recording::RecorderInput;
pub(crate) use sdk::SdkInput;

pub(super) const fn classify_recorder(name: &str) -> RecorderInput {
    recording::classify(name)
}

pub(super) const fn classify_sdk(owner: Owner, name: &str) -> SdkInput {
    sdk::classify(owner, name)
}

#[inline]
pub(super) fn prepare_recorder(cpu: &mut cpu::Cpu, kind: RecorderInput) -> Result<(), BootFault> {
    recording::prepare(cpu, kind)
}

#[inline]
pub(super) fn prepare_sdk(cpu: &mut cpu::Cpu, kind: SdkInput) -> Result<(), BootFault> {
    sdk::prepare(cpu, kind)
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

/// Capture-only observation of the original guarded subset, before publication.
#[track_caller]
pub(crate) fn observe_cpu_write_admission(
    cpu: &mut cpu::Cpu,
    ranges: &[(u64, u64)],
    observe: impl FnOnce(&[(u64, u64)]),
) -> Result<(), BootFault> {
    let wanted = wanted_ranges(&[], ranges)?;
    observe(&wanted);
    admit_wanted(cpu, wanted)
}

/// Background CPU consumers have no active guest registers or virtual core.
/// Call before taking their owner; the caller retains and revalidates its own
/// operand configuration before consuming bytes. Publication uses the same
/// GPU authority and receipt engine as native faults and SDK inputs.
#[track_caller]
pub(crate) fn admit_host_cpu_ranges(
    space: &crate::map::SharedSpace,
    native: &SharedDevice,
    ranges: &[(u64, u64)],
    writes: bool,
) -> Result<(), BootFault> {
    if ranges.is_empty() {
        return Ok(());
    }
    let wanted = {
        let memory = space
            .lock()
            .map_err(|_| BootFault::Poisoned { what: "memory" })?;
        if writes {
            wanted_ranges_in(&memory, &[], ranges)
        } else {
            wanted_ranges_in(&memory, ranges, &[])
        }
    };
    if wanted.is_empty() {
        return Ok(());
    }
    trace(&wanted);
    publish(space, native, wanted)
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
#[inline]
fn admit_cpu_access(
    cpu: &mut cpu::Cpu,
    reads: &[(u64, u64)],
    writes: &[(u64, u64)],
) -> Result<(), BootFault> {
    if reads.is_empty() && writes.is_empty() {
        return Ok(());
    }
    let may_hit = active::with_rest(|rest| {
        let Some(guard) = rest.cpu_guard.as_ref() else {
            return false;
        };
        reads
            .iter()
            .chain(writes.iter())
            .any(|&(address, bytes)| bytes != 0 && guard.overlaps_fast(address, bytes))
    });
    if !may_hit {
        return Ok(());
    }
    admit_cpu_access_slow(cpu, reads, writes)
}

#[track_caller]
#[inline]
fn admit_cpu_1(cpu: &mut cpu::Cpu, addr: u64, bytes: u64, write: bool) -> Result<(), BootFault> {
    if !active::overlaps_guarded_fast(addr, bytes) {
        return Ok(());
    }
    if write {
        admit_cpu_access_slow(cpu, &[], &[(addr, bytes)])
    } else {
        admit_cpu_access_slow(cpu, &[(addr, bytes)], &[])
    }
}

#[track_caller]
#[inline]
fn admit_cpu_rw_same(cpu: &mut cpu::Cpu, addr: u64, bytes: u64) -> Result<(), BootFault> {
    if !active::overlaps_guarded_fast(addr, bytes) {
        return Ok(());
    }
    admit_cpu_access_slow(cpu, &[(addr, bytes)], &[(addr, bytes)])
}

#[track_caller]
#[inline]
fn admit_cpu_rw(
    cpu: &mut cpu::Cpu,
    read_range: (u64, u64),
    write_range: (u64, u64),
) -> Result<(), BootFault> {
    if !active::overlaps_guarded_fast_2(read_range, write_range) {
        return Ok(());
    }
    admit_cpu_access_slow(cpu, &[read_range], &[write_range])
}

#[track_caller]
#[inline]
fn admit_cpu_2_reads(cpu: &mut cpu::Cpu, r0: (u64, u64), r1: (u64, u64)) -> Result<(), BootFault> {
    if !active::overlaps_guarded_fast_2(r0, r1) {
        return Ok(());
    }
    admit_cpu_access_slow(cpu, &[r0, r1], &[])
}

#[cold]
#[inline(never)]
#[track_caller]
fn admit_cpu_access_slow(
    cpu: &mut cpu::Cpu,
    reads: &[(u64, u64)],
    writes: &[(u64, u64)],
) -> Result<(), BootFault> {
    let wanted = active::with_space(|memory| Ok(wanted_ranges_in(memory, reads, writes)))
        .map_err(|detail| BootFault::Memory { detail })?;
    admit_wanted(cpu, wanted)
}

/// Capture only after the original SDK owner and argument validation. The
/// selected CPU ranges are requests, not resource or completion authority.
pub(super) struct PendingRead(Vec<(u64, u64)>);

impl PendingRead {
    #[inline]
    pub(super) fn capture(address: u64, bytes: u64) -> Result<Option<Self>, BootFault> {
        if !active::overlaps_guarded_fast(address, bytes) {
            return Ok(None);
        }
        Self::capture_slow(address, bytes)
    }

    #[cold]
    #[inline(never)]
    fn capture_slow(address: u64, bytes: u64) -> Result<Option<Self>, BootFault> {
        let wanted =
            active::with_space(|memory| Ok(wanted_ranges_in(memory, &[(address, bytes)], &[])))
                .map_err(|detail| BootFault::Memory { detail })?;
        Ok((!wanted.is_empty()).then_some(Self(wanted)))
    }

    /// Drop the selecting SDK owner before the original producer publication.
    #[track_caller]
    pub(super) fn admit(self, cpu: &mut cpu::Cpu) -> Result<(), BootFault> {
        admit_wanted(cpu, self.0)
    }
}

#[track_caller]
fn admit_wanted(cpu: &mut cpu::Cpu, wanted: Vec<(u64, u64)>) -> Result<(), BootFault> {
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
    let may_hit = active::with_rest(|rest| {
        let Some(guard) = rest.cpu_guard.as_ref() else {
            return false;
        };
        reads
            .iter()
            .chain(writes.iter())
            .any(|&(address, bytes)| bytes != 0 && guard.overlaps_fast(address, bytes))
    });
    if !may_hit {
        return Ok(Vec::new());
    }
    active::with_space(|memory| Ok(wanted_ranges_in(memory, reads, writes)))
        .map_err(|detail| BootFault::Memory { detail })
}

fn wanted_ranges_in(
    memory: &memory::AddressSpace,
    reads: &[(u64, u64)],
    writes: &[(u64, u64)],
) -> Vec<(u64, u64)> {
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
    wanted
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
