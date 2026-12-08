//! Nonfaulting copies for callers retaining the address-space mutex.
use super::{Fail, HostMap};
use crate::PAGE_SIZE;
use std::ffi::c_void;
use std::os::raw::{c_int, c_ulong};
use std::sync::atomic::{AtomicI32, AtomicU8, AtomicU64, Ordering};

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

#[inline]
pub(super) unsafe fn atomic_read_bytes(mut src: u64, mut dst: &mut [u8]) {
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

#[inline]
pub(super) unsafe fn atomic_write_bytes(mut dst: u64, mut src: &[u8]) {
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
    /// Verified readable guest read under the address-space lock.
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
                let src = mapping
                    .shared
                    .as_ref()
                    .map_or(addr, |view| view.address(addr - mapping.addr));
                unsafe { atomic_read_bytes(src, out) };
                return Ok(());
            }
        }
        if !self.is_readable(addr, size) {
            return Err(crate::Error::Unreadable { addr, size });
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
            let src = mapping
                .shared
                .as_ref()
                .map_or(cursor, |view| view.address(cursor - mapping.addr));
            unsafe { atomic_read_bytes(src, part) };
            cursor += seg_len;
            dst = rest;
        }
        Ok(())
    }

    /// Permission checks belong to the caller.
    pub(super) fn store_cpu(&self, addr: u64, data: &[u8]) -> Result<(), Fail> {
        if data.is_empty() {
            return Ok(());
        }
        let size = data.len() as u64;
        let end = addr.checked_add(size).ok_or(Fail { addr, size })?;
        if let Some((index, _)) = self.locate(addr) {
            let mapping = &self.maps[index];
            if end <= mapping.addr + mapping.len {
                let dst = mapping
                    .shared
                    .as_ref()
                    .map_or(addr, |view| view.address(addr - mapping.addr));
                unsafe { atomic_write_bytes(dst, data) };
                return Ok(());
            }
        }
        let local = IoVec {
            iov_base: data.as_ptr() as *mut c_void,
            iov_len: data.len(),
        };
        let remote = IoVec {
            iov_base: addr as *mut c_void,
            iov_len: data.len(),
        };
        if (unsafe { process_vm_writev(current_pid(), &local, 1, &remote, 1, 0) })
            == data.len() as isize
        {
            return Ok(());
        }
        Err(Fail { addr, size })
    }

    pub(crate) fn read_cpu(addr: u64, out: &mut [u8]) -> Result<(), crate::Error> {
        let size = out.len() as u64;
        if out.is_empty() || Self::read(addr, out) {
            return Ok(());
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
