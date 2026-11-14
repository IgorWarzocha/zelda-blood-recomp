//! Nonfaulting kernel copies for callers retaining the address-space mutex.
use super::{Fail, HostMap, IoVec, process_vm_readv, process_vm_writev};
use std::{ffi::c_void, os::raw::c_int};

impl HostMap {
    /// USER_MODE_ONLY turns an unresolved kernel access into a short copy,
    /// never a broker wait while the caller owns the address-space lock.
    /// Permission/ownership checks and dirty accounting belong to the caller.
    pub(super) fn store_cpu(&self, addr: u64, data: &[u8]) -> Result<(), Fail> {
        if data.is_empty() {
            return Ok(());
        }
        let size = data.len() as u64;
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
            (unsafe { process_vm_writev(std::process::id() as c_int, &local, 1, &remote, 1, 0) })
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
        let local = IoVec {
            iov_base: out.as_mut_ptr().cast(),
            iov_len: out.len(),
        };
        let remote = IoVec {
            iov_base: addr as *mut c_void,
            iov_len: out.len(),
        };
        let copied =
            unsafe { process_vm_readv(std::process::id() as c_int, &local, 1, &remote, 1, 0) };
        copied == out.len() as isize
    }
}
