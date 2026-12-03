//! Host/cgroup headroom and release of allocator-owned, already-free pages.

#[derive(Clone, Copy, Debug)]
pub struct HeapUsage {
    pub live_bytes: u64,
    pub free_arena_bytes: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct MemoryPressure {
    /// Minimum of host MemAvailable and every finite cgroup high/max gap.
    pub available_bytes: u64,
    pub host_available_bytes: u64,
    pub cgroup_limit: Option<u64>,
    pub cgroup_charge: Option<u64>,
    pub rss_bytes: Option<u64>,
    pub heap: Option<HeapUsage>,
}

#[derive(Clone, Copy, Debug)]
pub struct HeapRelease {
    pub before: HeapUsage,
    pub after: HeapUsage,
    pub rss_before: Option<u64>,
    pub rss_after: Option<u64>,
    pub released: bool,
}

fn kib_field(text: &str, field: &str) -> Option<u64> {
    text.lines().find_map(|line| {
        let value = line.strip_prefix(field)?.split_whitespace().next()?;
        value.parse::<u64>().ok()?.checked_mul(1024)
    })
}

pub fn resident_bytes() -> Option<u64> {
    kib_field(
        &std::fs::read_to_string("/proc/self/status").ok()?,
        "VmRSS:",
    )
}

pub fn memory_pressure() -> Option<MemoryPressure> {
    let mut pressure = memory_headroom()?;
    pressure.rss_bytes = resident_bytes();
    pressure.heap = heap_usage();
    Some(pressure)
}

/// Fresh kernel headroom only. Admission must not lock every libc arena on
/// each poll, especially while holding the shared compilation-credit mutex.
pub fn memory_headroom() -> Option<MemoryPressure> {
    let host_available_bytes = kib_field(
        &std::fs::read_to_string("/proc/meminfo").ok()?,
        "MemAvailable:",
    )?;
    let cgroup = super::cgroup::limiting_group();
    let rss_bytes = cgroup.is_none().then(resident_bytes).flatten();
    Some(MemoryPressure {
        available_bytes: cgroup.as_ref().map_or(host_available_bytes, |group| {
            host_available_bytes.min(group.headroom())
        }),
        host_available_bytes,
        cgroup_limit: cgroup.as_ref().map(|v| v.limit),
        cgroup_charge: cgroup.map(|v| v.charge),
        rss_bytes,
        heap: None,
    })
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn heap_usage() -> Option<HeapUsage> {
    // mallinfo2 observes the supported libc allocator, including native driver
    // allocations. It does not pretend that all process RSS is allocator data.
    let info = unsafe { libc::mallinfo2() };
    Some(HeapUsage {
        live_bytes: (info.uordblks as u64).saturating_add(info.hblkhd as u64),
        free_arena_bytes: info.fordblks as u64,
    })
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn heap_usage() -> Option<HeapUsage> {
    None
}

/// Return only libc-owned free pages. Live Rust/driver/native GPU objects and
/// their pointers are untouched. Call at a phase boundary or measured pressure,
/// not as a per-allocation workaround. Unsupported allocators remain visible.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn release_idle_heap() -> Option<HeapRelease> {
    let before = heap_usage()?;
    let rss_before = resident_bytes();
    let released = unsafe { libc::malloc_trim(0) } != 0;
    Some(HeapRelease {
        before,
        after: heap_usage()?,
        rss_before,
        rss_after: resident_bytes(),
        released,
    })
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn release_idle_heap() -> Option<HeapRelease> {
    None
}
