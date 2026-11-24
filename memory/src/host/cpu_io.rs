//! Nonfaulting kernel copies for callers retaining the address-space mutex.
use super::{Fail, HostMap, IoVec, process_identity, process_vm_readv, process_vm_writev};
use std::ffi::c_void;
use std::mem::MaybeUninit;

// Below Linux IOV_MAX, with bounded temporary metadata and retained pages.
pub(super) const READ_BATCH_LIMIT: usize = 64;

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
                process_identity::current(),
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
            (unsafe { process_vm_writev(process_identity::current(), &local, 1, &remote, 1, 0) })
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
    let copied = unsafe { process_vm_readv(process_identity::current(), &local, 1, &remote, 1, 0) };
    copied == local.iov_len as isize
}
