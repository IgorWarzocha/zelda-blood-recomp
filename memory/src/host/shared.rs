//! A stable device/publication view of watched guest pages.
use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::raw::c_int;
use std::os::unix::fs::FileExt;

use super::{MAP_NORESERVE, PROT_READ, PROT_WRITE, exclude_from_core, mmap, mmap_failed, munmap};

const MAP_SHARED: c_int = 1;
unsafe extern "C" {
    fn memfd_create(name: *const u8, flags: u32) -> c_int;
    fn ftruncate(fd: c_int, length: i64) -> c_int;
    fn fallocate(fd: c_int, mode: c_int, offset: i64, len: i64) -> c_int;
}

pub(super) struct Shared {
    fd: File,
    canonical: u64,
    len: u64,
}

impl Shared {
    pub fn new(len: u64) -> io::Result<Self> {
        let size = i64::try_from(len).map_err(|_| io::Error::other("memfd length overflow"))?;
        let fd = unsafe { memfd_create(c"guest-pages".as_ptr().cast(), 1) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let fd = unsafe { File::from_raw_fd(fd) };
        if unsafe { ftruncate(fd.as_raw_fd(), size) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let view = unsafe {
            mmap(
                std::ptr::null_mut(),
                len as usize,
                PROT_READ | PROT_WRITE,
                MAP_SHARED | MAP_NORESERVE,
                fd.as_raw_fd(),
                0,
            )
        };
        if view == mmap_failed() {
            return Err(io::Error::last_os_error());
        }
        if let Err(error) = exclude_from_core(view, len as usize) {
            unsafe { munmap(view, len as usize) };
            return Err(error);
        }
        Ok(Self {
            fd,
            canonical: view as u64,
            len,
        })
    }

    pub fn fd(&self) -> c_int {
        self.fd.as_raw_fd()
    }

    pub fn address(&self, offset: u64) -> u64 {
        self.canonical + offset
    }

    /// Observe the retained original backing through the kernel. Concurrent
    /// native stores may be observed, but never create a Rust data race. This
    /// neither accesses guest PTEs nor grants CPU/GPU ownership. The caller
    /// retains mapping and guard/history owners and supplies readable bounds.
    pub(super) fn read(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
        if offset
            .checked_add(out.len() as u64)
            .is_none_or(|end| end > self.len)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "shared read outside backing",
            ));
        }
        self.fd.read_exact_at(out, offset)
    }

    /// Shared mappings retain bytes after MADV_DONTNEED. Punching the backing
    /// object is required to preserve anonymous decommit/recommit zeroing.
    pub fn discard(&self, offset: u64, len: u64) -> io::Result<()> {
        if unsafe { fallocate(self.fd(), 3, offset as i64, len as i64) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        unsafe { munmap(self.canonical as *mut c_void, self.len as usize) };
    }
}
