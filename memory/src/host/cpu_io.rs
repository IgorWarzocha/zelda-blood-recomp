//! Nonfaulting copies for callers retaining the address-space mutex.
use super::{Fail, HostMap, ST_RW, guard::State};
use crate::{GuestAddr, PAGE_SIZE};
use std::ffi::c_void;
use std::mem::MaybeUninit;
use std::os::raw::{c_int, c_ulong};
use std::sync::{
    Arc,
    atomic::{AtomicI32, AtomicU8, AtomicU64, Ordering},
};

#[allow(unknown_lints, missing_unsafe_on_extern)]
unsafe extern "C" {
    fn process_vm_readv(
        pid: c_int,
        local_iov: *const IoVec,
        liovcnt: c_ulong,
        remote_iov: *const IoVec,
        riovcnt: c_ulong,
        flags: c_ulong,
    ) -> isize;
    fn process_vm_writev(
        pid: c_int,
        local_iov: *const IoVec,
        liovcnt: c_ulong,
        remote_iov: *const IoVec,
        riovcnt: c_ulong,
        flags: c_ulong,
    ) -> isize;
}

#[repr(C)]
struct IoVec {
    iov_base: *mut c_void,
    iov_len: usize,
}

// Below Linux IOV_MAX, with bounded temporary metadata and retained pages.
pub(super) const READ_BATCH_LIMIT: usize = 64;

/// Race-free relaxed copy from a verified committed, unguarded canonical or
/// unwatched guest mapping without constructing a Rust slice over guest RAM.
#[inline]
unsafe fn atomic_read_bytes(mut src: u64, mut dst: &mut [u8]) {
    while !dst.is_empty() && (src & 7) != 0 {
        dst[0] = unsafe { &*(src as *const AtomicU8) }.load(Ordering::Relaxed);
        src += 1;
        dst = &mut dst[1..];
    }
    while dst.len() >= 8 {
        let word = unsafe { &*(src as *const AtomicU64) }.load(Ordering::Relaxed);
        dst[..8].copy_from_slice(&word.to_ne_bytes());
        src += 8;
        dst = &mut dst[8..];
    }
    for byte in dst {
        *byte = unsafe { &*(src as *const AtomicU8) }.load(Ordering::Relaxed);
        src += 1;
    }
}

/// Race-free relaxed copy into uninitialized host memory from a verified
/// committed, unguarded canonical or unwatched guest mapping.
#[inline]
unsafe fn atomic_read_uninit(mut src: u64, dst: &mut [MaybeUninit<u8>]) -> &[u8] {
    let mut rest = &mut *dst;
    while !rest.is_empty() && (src & 7) != 0 {
        rest[0].write(unsafe { &*(src as *const AtomicU8) }.load(Ordering::Relaxed));
        src += 1;
        rest = &mut rest[1..];
    }
    while rest.len() >= 8 {
        let word = unsafe { &*(src as *const AtomicU64) }.load(Ordering::Relaxed);
        rest[..8].write_copy_of_slice(&word.to_ne_bytes());
        src += 8;
        rest = &mut rest[8..];
    }
    for byte in rest {
        byte.write(unsafe { &*(src as *const AtomicU8) }.load(Ordering::Relaxed));
        src += 1;
    }
    unsafe { std::slice::from_raw_parts(dst.as_ptr().cast(), dst.len()) }
}

/// Race-free relaxed store to a verified committed, writable, unguarded
/// canonical or unwatched guest mapping.
#[inline]
unsafe fn atomic_write_bytes(mut dst: u64, mut src: &[u8]) {
    while !src.is_empty() && (dst & 7) != 0 {
        unsafe { &*(dst as *const AtomicU8) }.store(src[0], Ordering::Relaxed);
        dst += 1;
        src = &src[1..];
    }
    while src.len() >= 8 {
        let word = u64::from_ne_bytes(src[..8].try_into().unwrap());
        unsafe { &*(dst as *const AtomicU64) }.store(word, Ordering::Relaxed);
        dst += 8;
        src = &src[8..];
    }
    for &byte in src {
        unsafe { &*(dst as *const AtomicU8) }.store(byte, Ordering::Relaxed);
        dst += 1;
    }
}

impl HostMap {
    /// Read caller-owned canonical sources without granting CPU admission.
    /// The caller retains history ownership and COW protection for the batch.
    pub(super) fn read_many(parts: &mut [(u64, &mut [MaybeUninit<u8>])]) -> std::io::Result<()> {
        use std::io::{Error, ErrorKind};
        if parts.is_empty() {
            return Ok(());
        }
        if parts.len() > READ_BATCH_LIMIT {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "canonical read batch size",
            ));
        }
        let bytes = parts
            .iter()
            .try_fold(0usize, |total, (_, out)| {
                total
                    .checked_add(out.len())
                    .filter(|&sum| sum <= isize::MAX as usize)
            })
            .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "canonical read batch overflow"))?;
        let local: Vec<_> = parts
            .iter_mut()
            .map(|(_, out)| IoVec {
                iov_base: out.as_mut_ptr().cast(),
                iov_len: out.len(),
            })
            .collect();
        let remote: Vec<_> = parts
            .iter()
            .map(|(addr, out)| IoVec {
                iov_base: *addr as *mut c_void,
                iov_len: out.len(),
            })
            .collect();
        let copied = unsafe {
            process_vm_readv(
                current_pid(),
                local.as_ptr(),
                local.len() as _,
                remote.as_ptr(),
                remote.len() as _,
                0,
            )
        };
        if copied < 0 {
            return Err(Error::last_os_error());
        }
        if copied as usize != bytes {
            return Err(Error::new(
                ErrorKind::UnexpectedEof,
                format!("canonical read batch copied {copied} of {bytes} bytes"),
            ));
        }
        Ok(())
    }

    /// Verified readable, unguarded guest read under the address-space lock.
    /// Uses the canonical memfd alias or unwatched direct mapping to avoid
    /// kernel syscalls and uffd broker waits while preserving exact guards.
    pub(crate) fn read_guest(&self, addr: u64, out: &mut [u8]) -> Result<(), crate::Error> {
        if out.is_empty() {
            return Ok(());
        }
        let size = out.len() as u64;
        let Some(end) = addr.checked_add(size) else {
            return Err(crate::Error::Unreadable { addr, size });
        };
        // Fast path: single mapping covers the entire read (stacks, heaps, NVN structs).
        if let Some((index, slot)) = self.locate(addr) {
            let mapping = &self.maps[index];
            if end <= mapping.addr + mapping.len {
                let first_page = addr & !(PAGE_SIZE - 1);
                let last_page = (end - 1) & !(PAGE_SIZE - 1);
                let count = ((last_page - first_page) / PAGE_SIZE) as usize + 1;
                if !mapping.state.allow(slot, count, false) {
                    return Err(crate::Error::Unreadable { addr, size });
                }
                if mapping.native {
                    let guard = self.cpu_guard();
                    if guard.as_ref().is_some_and(|g| g.overlaps(addr, size)) {
                        return Err(crate::Error::Host {
                            what: "CPU read requires GPU page admission",
                            addr,
                            size,
                        });
                    }
                    if let Some(view) = &mapping.shared {
                        unsafe { atomic_read_bytes(view.address(addr - mapping.addr), out) };
                        return Ok(());
                    }
                    return Self::read_cpu(guard.as_ref(), addr, out);
                }
                unsafe { atomic_read_bytes(addr, out) };
                return Ok(());
            }
        }
        if !self.is_readable(addr, size) {
            return Err(crate::Error::Unreadable { addr, size });
        }
        let guard = self.cpu_guard();
        if guard.as_ref().is_some_and(|g| g.overlaps(addr, size)) {
            return Err(crate::Error::Host {
                what: "CPU read requires GPU page admission",
                addr,
                size,
            });
        }
        let mut cursor = addr;
        let mut dst = out;
        while !dst.is_empty() {
            let (index, _) = self
                .locate(cursor)
                .ok_or(crate::Error::Unreadable { addr, size })?;
            let mapping = &self.maps[index];
            let seg_len = (mapping.addr + mapping.len - cursor).min(dst.len() as u64);
            let (part, rest) = dst.split_at_mut(seg_len as usize);
            if let Some(view) = &mapping.shared {
                unsafe { atomic_read_bytes(view.address(cursor - mapping.addr), part) };
            } else if !mapping.native {
                unsafe { atomic_read_bytes(cursor, part) };
            } else {
                Self::read_cpu(guard.as_ref(), cursor, part)?;
            }
            cursor += seg_len;
            dst = rest;
        }
        Ok(())
    }

    /// Direct relaxed read from a caller-verified canonical alias or unwatched mapping.
    pub(crate) fn read_direct(addr: u64, out: &mut [u8]) {
        if !out.is_empty() {
            unsafe { atomic_read_bytes(addr, out) };
        }
    }

    /// Direct relaxed read into spare capacity from a caller-verified canonical alias.
    pub(crate) fn read_uninit_direct(addr: u64, out: &mut [MaybeUninit<u8>]) -> &[u8] {
        unsafe { atomic_read_uninit(addr, out) }
    }

    pub(crate) fn read_append_direct(addr: u64, size: usize, out: &mut Vec<u8>) -> bool {
        if size == 0 {
            return true;
        }
        let Some(end) = out.len().checked_add(size) else {
            return false;
        };
        if out.try_reserve(size).is_err() {
            return false;
        }
        unsafe { atomic_read_uninit(addr, &mut out.spare_capacity_mut()[..size]) };
        unsafe { out.set_len(end) };
        true
    }

    /// USER_MODE_ONLY turns an unresolved kernel access into a short copy,
    /// never a broker wait while the caller owns the address-space lock.
    /// Permission/ownership checks and dirty accounting belong to the caller.
    pub(super) fn store_cpu(&self, addr: u64, data: &[u8]) -> Result<(), Fail> {
        if data.is_empty() {
            return Ok(());
        }
        let size = data.len() as u64;
        let end = addr.checked_add(size).ok_or(Fail { addr, size })?;
        if let Some((index, _)) = self.locate(addr) {
            let mapping = &self.maps[index];
            if end <= mapping.addr + mapping.len {
                if !mapping.native {
                    unsafe { atomic_write_bytes(addr, data) };
                    return Ok(());
                }
                let guard = self.cpu_guard();
                if guard
                    .as_ref()
                    .is_some_and(|guard| guard.overlaps(addr, size))
                {
                    return Err(Fail { addr, size });
                }
                self.preserve_cpu_generations(addr, size)?;
                if let Some(view) = &mapping.shared {
                    unsafe { atomic_write_bytes(view.address(addr - mapping.addr), data) };
                    return Ok(());
                }
            }
        }
        let guard = self.cpu_guard();
        if guard
            .as_ref()
            .is_some_and(|guard| guard.overlaps(addr, size))
        {
            return Err(Fail { addr, size });
        }
        self.preserve_cpu_generations(addr, size)?;
        let store = || {
            let local = IoVec {
                iov_base: data.as_ptr() as *mut c_void,
                iov_len: data.len(),
            };
            let remote = IoVec {
                iov_base: addr as *mut c_void,
                iov_len: data.len(),
            };
            (unsafe { process_vm_writev(current_pid(), &local, 1, &remote, 1, 0) })
                == data.len() as isize
        };
        if store() {
            return Ok(());
        }
        if let Some(guard) = guard {
            guard
                .prepare_cpu_write(addr, size)
                .map_err(|_| Fail { addr, size })?;
            if store() {
                return Ok(());
            }
        }
        Err(Fail { addr, size })
    }

    /// A kernel copy cannot service USER_MODE_ONLY minor faults. Retry that
    /// copy after installing only unguarded guest PTEs, never through an alias.
    pub(crate) fn read_cpu(
        guard: Option<&super::CpuGuard>,
        addr: u64,
        out: &mut [u8],
    ) -> Result<(), crate::Error> {
        let size = out.len() as u64;
        if out.is_empty() {
            return Ok(());
        }
        if guard.is_some_and(|guard| guard.overlaps(addr, size)) {
            return Err(crate::Error::Host {
                what: "CPU read requires GPU page admission",
                addr,
                size,
            });
        }
        if Self::read(addr, out) {
            return Ok(());
        }
        if let Some(guard) = guard {
            guard
                .prepare_cpu_read(addr, size)
                .map_err(|error| crate::Error::Host {
                    what: if error.kind() == std::io::ErrorKind::WouldBlock {
                        "CPU read raced GPU page admission"
                    } else {
                        "CPU read guest PTE preparation"
                    },
                    addr,
                    size,
                })?;
            if Self::read(addr, out) {
                return Ok(());
            }
        }
        Err(crate::Error::Host {
            what: "CPU read process_vm_readv copy",
            addr,
            size,
        })
    }

    /// `plat_mem_read`: copy `out.len()` bytes, or fail without faulting.
    pub fn read(addr: u64, out: &mut [u8]) -> bool {
        if out.is_empty() {
            return true;
        }
        read_into(
            addr,
            IoVec {
                iov_base: out.as_mut_ptr().cast(),
                iov_len: out.len(),
            },
        )
    }

    /// Fill owned spare capacity without exposing a partially copied suffix.
    pub(crate) fn read_uninit(addr: u64, out: &mut [std::mem::MaybeUninit<u8>]) -> Option<&[u8]> {
        (out.is_empty()
            || read_into(
                addr,
                IoVec {
                    iov_base: out.as_mut_ptr().cast(),
                    iov_len: out.len(),
                },
            ))
        .then(|| {
            // A full synchronous kernel copy initialized exactly this slice.
            unsafe { std::slice::from_raw_parts(out.as_ptr().cast(), out.len()) }
        })
    }

    pub(crate) fn read_append(addr: u64, size: usize, out: &mut Vec<u8>) -> bool {
        if size == 0 {
            return true;
        }
        let Some(end) = out.len().checked_add(size) else {
            return false;
        };
        if out.try_reserve(size).is_err() {
            return false;
        }
        if Self::read_uninit(addr, &mut out.spare_capacity_mut()[..size]).is_none() {
            return false;
        }
        // SAFETY: reserve retained at least size writable spare bytes. The
        // synchronous syscall reported that every byte was initialized. No
        // u8 slice covered the spare capacity, and failures keep the old len.
        unsafe { out.set_len(end) };
        true
    }
}

fn read_into(addr: u64, local: IoVec) -> bool {
    let remote = IoVec {
        iov_base: addr as *mut c_void,
        iov_len: local.iov_len,
    };
    let copied = unsafe { process_vm_readv(current_pid(), &local, 1, &remote, 1, 0) };
    copied == local.iov_len as isize
}

// Self I/O uses the original PID only in the owner process. A libc-fork child
// disables reuse until exec, so it cannot address the parent's memory.
const INITIALIZING: c_int = -1;
const UNCACHED: c_int = -2;
static PID: AtomicI32 = AtomicI32::new(0);

#[allow(unknown_lints, missing_unsafe_on_extern)]
unsafe extern "C" {
    fn pthread_atfork(
        prepare: Option<extern "C" fn()>,
        parent: Option<extern "C" fn()>,
        child: Option<extern "C" fn()>,
    ) -> c_int;
}

#[inline]
fn current_pid() -> c_int {
    let pid = PID.load(Ordering::Acquire);
    if pid > 0 {
        return pid;
    }
    if pid == 0
        && PID
            .compare_exchange(0, INITIALIZING, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    {
        return initialize();
    }
    // Never wait for an initializer that a forked child might not have inherited.
    std::process::id() as c_int
}

#[cold]
fn initialize() -> c_int {
    // The callback has static lifetime and only performs a lock-free atomic store.
    let registered = unsafe { pthread_atfork(None, None, Some(after_fork)) } == 0;
    let pid = std::process::id() as c_int;
    if registered {
        // A child callback can disable reuse while initialization is in progress.
        // Do not replace that decision with state inherited from the parent.
        let _ = PID.compare_exchange(INITIALIZING, pid, Ordering::Release, Ordering::Relaxed);
    } else {
        PID.store(UNCACHED, Ordering::Release);
    }
    pid
}

extern "C" fn after_fork() {
    PID.store(UNCACHED, Ordering::Release);
}

// Bounded observers borrow current CPU-owned bytes without making them visible.
/// Original reservation token and topology at this observation cut. Retaining
/// the existing Arc<()> prevents identity-allocation ABA without retaining the
/// mapping, backing, broker or address space. It does not freeze CPU writes.
#[derive(Clone, Debug)]
pub struct CpuReadIdentity {
    reservation: Arc<()>,
    pub offset: u64,
    pub topology: u64,
}

impl CpuReadIdentity {
    /// Process-local diagnostic label only. Equality uses the retained token.
    pub fn reservation(&self) -> usize {
        Arc::as_ptr(&self.reservation) as usize
    }
}

impl PartialEq for CpuReadIdentity {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.reservation, &other.reservation)
            && self.offset == other.offset
            && self.topology == other.topology
    }
}

impl Eq for CpuReadIdentity {}

/// A scoped read owner. AddressSpace and the original GPU guard/history lock
/// remain loaned for its lifetime. It does not create guest PTEs, harvest write
/// watches, publish GPU bytes, or return references to live guest RAM.
pub struct CpuReadLoan<'a> {
    host: &'a HostMap,
    guard: &'a State,
}

impl CpuReadLoan<'_> {
    /// Copy a selected readable span from its original mapping. Mutable spans
    /// require a shared canonical backing. Unshared spans must be read-only.
    /// Any missing permission, guard, backing or healthy mapping declines
    /// before reading. The caller must bound allocation and total capture work.
    pub fn read(&self, address: GuestAddr, out: &mut [u8]) -> Option<CpuReadIdentity> {
        let addr = address.get();
        let size = out.len() as u64;
        let end = addr.checked_add(size)?;
        if size == 0 {
            return None;
        }
        let (index, first) = self.host.locate(addr)?;
        let mapping = &self.host.maps[index];
        if end > mapping.addr + mapping.len || mapping.watch_failed {
            return None;
        }
        let last = ((end - 1 - mapping.addr) / PAGE_SIZE) as usize;
        let count = last.checked_sub(first)?.checked_add(1)?;
        let lo = addr & !(PAGE_SIZE - 1);
        let hi = end.checked_add(PAGE_SIZE - 1)? & !(PAGE_SIZE - 1);
        if !mapping.state.allow(first, count, false) || self.guard.overlaps(lo, hi) {
            return None;
        }
        if let Some(backing) = &mapping.shared {
            // The retained memfd supplies a kernel observation even if native
            // CPU writers run concurrently. No descriptor clone or guest PTE
            // access occurs, and the output is ordinary caller-owned memory.
            backing.read(addr - mapping.addr, out).ok()?;
        } else {
            let mut page = first;
            while page <= last {
                let (state, next) = mapping.state.run(page);
                if state == ST_RW || next <= page {
                    return None;
                }
                page = next;
            }
            // Only unshared read-only mappings reach this raw copy. Native CPU
            // writers cannot write these pages, and AddressSpace prevents a
            // permission change/remap while the original owner is loaned.
            unsafe {
                std::ptr::copy_nonoverlapping(addr as *const u8, out.as_mut_ptr(), out.len())
            };
        }
        Some(CpuReadIdentity {
            reservation: Arc::clone(&mapping.identity),
            offset: addr - mapping.addr,
            topology: mapping.observation_topology,
        })
    }
}

impl HostMap {
    pub(crate) fn diagnostic_cpu_read<T>(
        &self,
        read: impl FnOnce(&CpuReadLoan<'_>) -> T,
    ) -> Option<T> {
        let guard = self.cpu_guard()?;
        let state = guard.try_state()?;
        Some(read(&CpuReadLoan {
            host: self,
            guard: &state,
        }))
    }
}
