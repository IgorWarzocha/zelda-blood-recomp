//! Reads that fail on unmapped memory instead of crashing, and aligned blocks.

use crate::{Address, Result, os};

/// Copies `out.len()` bytes. Failure means the memory is unmapped, not a crash.
pub fn read_bytes(addr: Address, out: &mut [u8]) -> Result<()> {
    let mut local = libc::iovec {
        iov_base: out.as_mut_ptr() as *mut libc::c_void,
        iov_len: out.len(),
    };
    let remote = libc::iovec {
        iov_base: addr.raw() as *mut libc::c_void,
        iov_len: out.len(),
    };
    let got = unsafe { libc::process_vm_readv(libc::getpid(), &local, 1, &remote, 1, 0) };
    if got == out.len() as isize {
        Ok(())
    } else {
        let _ = local;
        os::fail()
    }
}

pub fn is_readable(addr: Address, len: u64) -> Result<bool> {
    let mut byte = 0u8;
    let end = addr.raw().saturating_add(if len == 0 { 1 } else { len });
    let mut at = addr.raw();
    while at < end {
        if read_bytes(Address::from_raw(at), std::slice::from_mut(&mut byte)).is_err() {
            return Ok(false);
        }
        at = (at | 4095) + 1;
    }
    Ok(true)
}

/// Allocation freed with [`Aligned::free`]. The pointer is aligned to `align`.
#[derive(Debug)]
pub struct Aligned {
    ptr: *mut u8,
    len: usize,
}

impl Aligned {
    pub fn allocate(size: usize, align: usize) -> Result<Self> {
        let align = align.max(std::mem::size_of::<*mut ()>());
        let mut ptr = std::ptr::null_mut();
        let rc = unsafe { libc::posix_memalign(&mut ptr, align, size) };
        if rc != 0 {
            return Err(crate::Error::Os(rc));
        }
        Ok(Self {
            ptr: ptr as *mut u8,
            len: size,
        })
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }

    pub fn free(self) -> Result<()> {
        Ok(())
    }
}

impl Drop for Aligned {
    fn drop(&mut self) {
        unsafe { libc::free(self.ptr as *mut libc::c_void) };
    }
}
