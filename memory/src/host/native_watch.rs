//! Async native write watch and synchronous shmem minor-fault registration.
use std::fs::{File, OpenOptions};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::raw::{c_int, c_long, c_ulong};

use super::cpu_watch::WatchCapture;

const FAULT_LOCATION: u64 = (1 << 8) | (1 << 11); // THREAD_ID and EXACT_ADDRESS
const FEATURES: u64 = (1 << 15) | (1 << 13) | (1 << 12) | (1 << 10) | FAULT_LOCATION;
const WRITTEN: u64 = 1 << 1;
const PRESENT: u64 = 1 << 3;
const SWAPPED: u64 = 1 << 4;
const ZERO: u64 = 1 << 5;
const fn iowr(kind: u64, number: u64, size: usize) -> c_ulong {
    ((3 << 30) | ((size as u64) << 16) | (kind << 8) | number) as c_ulong
}
#[repr(C)]
struct Api {
    api: u64,
    features: u64,
    ioctls: u64,
}
#[repr(C)]
struct Register {
    start: u64,
    len: u64,
    mode: u64,
    ioctls: u64,
}
#[repr(C)]
struct WriteProtect {
    start: u64,
    len: u64,
    mode: u64,
}
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub(super) struct Region {
    pub start: u64,
    pub end: u64,
    categories: u64,
}
#[derive(Default)]
#[repr(C)]
struct Scan {
    size: u64,
    flags: u64,
    start: u64,
    end: u64,
    walk_end: u64,
    vec: u64,
    vec_len: u64,
    max_pages: u64,
    category_inverted: u64,
    category_mask: u64,
    category_anyof_mask: u64,
    return_mask: u64,
}
// ioctl request numbers encode these exact Linux UAPI layout sizes.
const _: () = {
    assert!(size_of::<Api>() == 24);
    assert!(size_of::<Register>() == 32);
    assert!(size_of::<WriteProtect>() == 24);
    assert!(size_of::<Region>() == 24);
    assert!(size_of::<Scan>() == 96);
};
unsafe extern "C" {
    fn syscall(number: c_long, ...) -> c_long;
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
}

fn open_sync() -> io::Result<OwnedFd> {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    let fd = unsafe { syscall(323, 0x80000 | 0x800 | 1) };
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    let fd: c_long = -1;
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let fd = unsafe { OwnedFd::from_raw_fd(fd as c_int) };
    let required = (1 << 0) | (1 << 10) | (1 << 12) | (1 << 13) | FAULT_LOCATION;
    let mut api = Api {
        api: 0xaa,
        features: required,
        ioctls: 0,
    };
    if unsafe { ioctl(fd.as_raw_fd(), iowr(0xaa, 0x3f, size_of::<Api>()), &mut api) } < 0 {
        return Err(io::Error::last_os_error());
    }
    if api.features & required != required {
        return Err(io::Error::other(
            "kernel lacks synchronous shared WP/minor faults",
        ));
    }
    Ok(fd)
}

pub(super) fn write_protect(fd: c_int, start: u64, len: u64, protected: bool) -> io::Result<()> {
    let mut request = WriteProtect {
        start,
        len,
        mode: u64::from(protected),
    };
    if unsafe { ioctl(fd, iowr(0xaa, 6, size_of::<WriteProtect>()), &mut request) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Only CPU-owned pages may migrate. Native accesses during the registration
/// gap precede the new capture cut; GPU-owned pages must never have this gap.
pub(super) fn migrate(from: c_int, to: c_int, start: u64, len: u64) {
    if let Err(error) = unregister(from, start, len)
        .and_then(|()| bind(to, start, len))
        .and_then(|()| write_protect(to, start, len, true))
        .and_then(|()| super::guard_linux::wake(from, start, len))
    {
        // UNREGISTER may fail after changing the start of a multi-VMA span.
        // Never continue with a missing registration or stranded old fault.
        eprintln!("memory: native watch migration {start:#x}+{len:#x} failed: {error}");
        std::process::abort();
    }
}

fn unregister(fd: c_int, start: u64, len: u64) -> io::Result<()> {
    let range = [start, len];
    let request = ((2u64 << 30) | (16 << 16) | (0xaa << 8) | 1) as c_ulong;
    if unsafe { ioctl(fd, request, range.as_ptr()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn bind(fd: c_int, start: u64, len: u64) -> io::Result<()> {
    let mut reg = Register {
        start,
        len,
        mode: 6,
        ioctls: 0,
    };
    if unsafe { ioctl(fd, iowr(0xaa, 0, size_of::<Register>()), &mut reg) } < 0 {
        return Err(io::Error::last_os_error());
    }
    if reg.ioctls & ((1 << 7) | (1 << 6)) != ((1 << 7) | (1 << 6)) {
        return Err(io::Error::other(
            "shared mapping lacks CONTINUE/WRITEPROTECT ioctls",
        ));
    }
    Ok(())
}

pub(super) struct NativeWatch {
    uffd: OwnedFd,
    pagemap: File,
    guard: super::CpuGuard,
}
impl NativeWatch {
    pub fn open() -> io::Result<Self> {
        // This host mapping implementation targets Linux x86-64, like the
        // compiled guest. Never borrow an architecture-dependent syscall ID.
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        let fd = unsafe { syscall(323, 0x80000 | 0x800 | 1) }; // CLOEXEC | NONBLOCK | USER_MODE_ONLY
        #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
        let fd: c_long = -1;
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let uffd = unsafe { OwnedFd::from_raw_fd(fd as c_int) };
        let mut api = Api {
            api: 0xaa,
            features: FEATURES,
            ioctls: 0,
        };
        if unsafe {
            ioctl(
                uffd.as_raw_fd(),
                iowr(0xaa, 0x3f, size_of::<Api>()),
                &mut api,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        if api.features & FEATURES != FEATURES {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "kernel lacks async/unpopulated/shmem WP or shmem minor faults",
            ));
        }
        let pagemap = OpenOptions::new().read(true).open("/proc/self/pagemap")?;
        // WP_ASYNC is per fd, not per WRITEPROTECT range. Promoted pages
        // move to the second context, using the same minor-fault broker.
        let sync = open_sync()?;
        let guard = super::CpuGuard::new(uffd.try_clone()?, sync);
        Ok(Self {
            uffd,
            pagemap,
            guard,
        })
    }
    pub fn guard(&self) -> super::CpuGuard {
        self.guard.clone()
    }
    pub fn register(&self, addr: u64, len: u64) -> io::Result<()> {
        let mut reg = Register {
            start: addr,
            len,
            mode: (1 << 1) | (1 << 2),
            ioctls: 0,
        };
        if unsafe {
            ioctl(
                self.uffd.as_raw_fd(),
                iowr(0xaa, 0, size_of::<Register>()),
                &mut reg,
            )
        } < 0
        {
            return Err(io::Error::last_os_error());
        }
        if reg.ioctls & ((1 << 7) | (1 << 6)) != ((1 << 7) | (1 << 6)) {
            self.unregister(addr, len)?;
            return Err(io::Error::other(
                "shared mapping lacks CONTINUE/WRITEPROTECT ioctls",
            ));
        }
        // This is the actual new PROT_NONE reservation, before guest use.
        // Verify scan availability now, when an unsupported kernel can still
        // select eager operation without invalidating any issued observation.
        let result = self
            .arm(addr, len)
            .and_then(|()| self.scan(addr, len, 3, &mut |_| Ok(())));
        if result.is_err() {
            self.unregister(addr, len)?;
        }
        result
    }

    fn unregister(&self, addr: u64, len: u64) -> io::Result<()> {
        let range = [addr, len];
        let request = ((2u64 << 30) | (16 << 16) | (0xaa << 8) | 1) as c_ulong;
        if unsafe { ioctl(self.uffd.as_raw_fd(), request, range.as_ptr()) } < 0 {
            // Leaving a failed minor registration active would allow an eager
            // mapping to block without a visibility owner.
            eprintln!(
                "memory: failed to unregister unusable native guard: {}",
                io::Error::last_os_error()
            );
            std::process::abort();
        }
        Ok(())
    }
    pub fn arm(&self, addr: u64, len: u64) -> io::Result<()> {
        self.guard.arm_watch(addr, len)
    }
    /// Observe without changing protections first. A WP scan sends an MMU
    /// invalidation for its entire range even when no pages are written;
    /// imported GPU host memory can therefore wait for GPU use on a clean scan.
    /// Re-arm only written ranges, recording every reset before proceeding.
    pub fn harvest(
        &self,
        addr: u64,
        len: u64,
        mut watch: Option<&mut WatchCapture>,
        mapping: Option<(usize, u64, bool)>,
        mut record: impl FnMut(Region),
    ) -> io::Result<()> {
        // The caller holds AddressSpace through source-epoch accounting.
        // Guarded async pages have their own history-locked observation point;
        // later broker resumes do not extend that observation's freshness.
        for (start, end, sync) in self.guard.harvest_spans(addr, len)? {
            if sync {
                if let Some(counts) = watch.as_deref_mut().map(|watch| &mut watch.counts) {
                    counts.sync_spans += 1;
                    counts.sync_pages += (end - start) / super::PAGE_SIZE;
                }
                for (start, end) in self.guard.harvest_sync(start, end)? {
                    if let Some(counts) = watch.as_deref_mut().map(|watch| &mut watch.counts) {
                        counts.sync_dirty_pages += (end - start) / super::PAGE_SIZE;
                    }
                    record(Region {
                        start,
                        end,
                        categories: WRITTEN,
                    });
                }
            } else {
                let started = watch.is_some().then(std::time::Instant::now);
                if let Some(watch) = watch.as_deref_mut() {
                    watch.async_span(start, end, mapping);
                }
                self.scan(start, end - start, 0, &mut |dirty| {
                    self.scan(dirty.start, dirty.end - dirty.start, 3, &mut |reset| {
                        if let Some(counts) = watch.as_deref_mut().map(|watch| &mut watch.counts) {
                            counts.async_dirty_pages +=
                                (reset.end - reset.start) / super::PAGE_SIZE;
                        }
                        record(reset);
                        Ok(())
                    })
                })?;
                if let Some((started, watch)) = started.zip(watch.as_deref_mut()) {
                    watch.counts.async_ns = watch
                        .counts
                        .async_ns
                        .saturating_add(started.elapsed().as_nanos().min(u64::MAX as u128) as u64);
                }
            }
        }
        Ok(())
    }

    fn scan(
        &self,
        addr: u64,
        len: u64,
        flags: u64,
        record: &mut impl FnMut(Region) -> io::Result<()>,
    ) -> io::Result<()> {
        let end = addr
            .checked_add(len)
            .ok_or_else(|| io::Error::other("write watch range overflow"))?;
        let mut at = addr;
        let mut regions = [Region::default(); 256];
        while at < end {
            let mut scan = Scan {
                size: size_of::<Scan>() as u64,
                flags,
                start: at,
                end,
                vec: regions.as_mut_ptr() as u64,
                vec_len: regions.len() as u64,
                category_inverted: ZERO,
                category_mask: WRITTEN | ZERO,
                category_anyof_mask: PRESENT | SWAPPED,
                return_mask: WRITTEN,
                ..Scan::default()
            };
            let count = unsafe {
                ioctl(
                    self.pagemap.as_raw_fd(),
                    iowr(b'f' as u64, 16, size_of::<Scan>()),
                    &mut scan,
                )
            };
            if count < 0 {
                return Err(io::Error::last_os_error());
            }
            if count as usize > regions.len() || scan.walk_end <= at || scan.walk_end > end {
                return Err(io::Error::other("write watch scan made invalid progress"));
            }
            for region in &regions[..count as usize] {
                if region.start < at
                    || region.end > scan.walk_end
                    || region.start >= region.end
                    || region.start % super::PAGE_SIZE != 0
                    || region.end % super::PAGE_SIZE != 0
                {
                    return Err(io::Error::other("write watch scan returned invalid region"));
                }
                record(*region)?;
            }
            at = scan.walk_end;
        }
        Ok(())
    }
}
