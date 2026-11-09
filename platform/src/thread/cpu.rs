//! Process and thread affinity, and the physical-core topology.

use crate::{CpuMask, Result, os};

/// Usable processors, the lowest processor of each physical core, and the
/// physical-core count. A count of zero means the topology is unknown.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CpuTopology {
    pub usable: CpuMask,
    pub first_of_each_core: CpuMask,
    pub physical_cores: u32,
}

pub(crate) fn set_thread_affinity(thread: libc::pthread_t, mask: CpuMask) -> Result<CpuMask> {
    let mut old = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::cpu_set_t>();
    let got = unsafe { libc::pthread_getaffinity_np(thread, size, &mut old) };
    if got != 0 {
        return Err(crate::Error::Os(got));
    }
    let set = set_from_mask(mask.raw());
    let set_rc = unsafe { libc::pthread_setaffinity_np(thread, size, &set) };
    if set_rc != 0 {
        return Err(crate::Error::Os(set_rc));
    }
    Ok(CpuMask::from_raw(mask_of(&old)))
}

/// Logical processors on the machine.
pub fn cpu_count() -> Result<u32> {
    let count = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) };
    Ok(if count > 0 { count as u32 } else { 1 })
}

/// Logical processors this process may run on. Size thread pools from this.
pub fn cpu_usable() -> Result<u32> {
    let mut set = unsafe { std::mem::zeroed() };
    if unsafe { libc::sched_getaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &mut set) } == 0
    {
        let count = count_set(&set);
        if count > 0 {
            return Ok(count);
        }
    }
    cpu_count()
}

pub fn cpu_topology() -> Result<CpuTopology> {
    let mut set = unsafe { std::mem::zeroed() };
    if unsafe { libc::sched_getaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &mut set) } != 0
    {
        return Ok(empty_topology());
    }
    let mut seen = [(0u64, 0u64); 64];
    let mut cores = 0usize;
    let mut all = 0u64;
    let mut first = 0u64;
    for cpu in 0..64 {
        if !isset(&set, cpu) {
            continue;
        }
        all |= 1u64 << cpu;
        let core = os::read_u64_file(&format!(
            "/sys/devices/system/cpu/cpu{cpu}/topology/core_id"
        ))
        .unwrap_or(cpu as u64);
        let package = os::read_u64_file(&format!(
            "/sys/devices/system/cpu/cpu{cpu}/topology/physical_package_id"
        ))
        .unwrap_or(0);
        if !seen[..cores]
            .iter()
            .any(|item| item.0 == core && item.1 == package)
        {
            seen[cores] = (core, package);
            cores += 1;
            first |= 1u64 << cpu;
        }
    }
    Ok(CpuTopology {
        usable: CpuMask::from_raw(all),
        first_of_each_core: CpuMask::from_raw(first),
        physical_cores: cores as u32,
    })
}

/// Restricts every thread of this process to `mask`. Later threads inherit it.
pub fn set_process_affinity(mask: CpuMask) -> Result<()> {
    let set = set_from_mask(mask.raw());
    let dir = os::c_path("/proc/self/task")?;
    let handle = unsafe { libc::opendir(dir.as_ptr()) };
    if handle.is_null() {
        return os::fail();
    }
    let mut failed = 0;
    loop {
        let entry = unsafe { libc::readdir(handle) };
        if entry.is_null() {
            break;
        }
        let name = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) };
        let Ok(text) = name.to_str() else { continue };
        if text.starts_with('.') {
            continue;
        }
        let Ok(tid) = text.parse::<libc::pid_t>() else {
            continue;
        };
        if unsafe { libc::sched_setaffinity(tid, std::mem::size_of::<libc::cpu_set_t>(), &set) }
            != 0
            && failed == 0
        {
            failed = os::errno();
        }
    }
    unsafe { libc::closedir(handle) };
    if failed == 0 {
        Ok(())
    } else {
        Err(crate::Error::Os(failed))
    }
}

/// CPU time of the thread with this id, or unknown.
pub fn thread_cpu_time(tid: u32) -> Result<Option<u64>> {
    match os::read_u64_file(&format!("/proc/self/task/{tid}/schedstat")) {
        Some(0) | None => Ok(None),
        Some(ns) => Ok(Some(ns)),
    }
}

fn empty_topology() -> CpuTopology {
    CpuTopology {
        usable: CpuMask::EMPTY,
        first_of_each_core: CpuMask::EMPTY,
        physical_cores: 0,
    }
}

fn set_bits(set: &libc::cpu_set_t) -> &[u64; 16] {
    const _: () = assert!(std::mem::size_of::<libc::cpu_set_t>() == 128);
    // glibc's cpu_set_t on x86_64 is sixteen u64s and nothing else.
    unsafe { &*(set as *const libc::cpu_set_t as *const [u64; 16]) }
}

fn set_bits_mut(set: &mut libc::cpu_set_t) -> &mut [u64; 16] {
    unsafe { &mut *(set as *mut libc::cpu_set_t as *mut [u64; 16]) }
}

fn mask_of(set: &libc::cpu_set_t) -> u64 {
    set_bits(set)[0]
}

fn set_from_mask(mask: u64) -> libc::cpu_set_t {
    let mut set = unsafe { std::mem::zeroed() };
    set_bits_mut(&mut set)[0] = mask;
    set
}

fn count_set(set: &libc::cpu_set_t) -> u32 {
    set_bits(set).iter().map(|word| word.count_ones()).sum()
}

fn isset(set: &libc::cpu_set_t, cpu: usize) -> bool {
    let word = cpu / 64;
    let bit = cpu % 64;
    word < 16 && set_bits(set)[word] & (1u64 << bit) != 0
}
