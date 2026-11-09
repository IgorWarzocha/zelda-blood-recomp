//! A file that only grows. Each write is one `O_APPEND` syscall, so it lands
//! whole at the end from any thread.

use std::os::fd::RawFd;

use crate::{Result, os};

#[derive(Debug)]
pub struct Append {
    fd: RawFd,
}

impl Append {
    /// Creates or truncates `path`.
    pub fn open(path: &str) -> Result<Self> {
        let path = os::c_path(path)?;
        let fd = unsafe {
            libc::open(
                path.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC | libc::O_APPEND | libc::O_CLOEXEC,
                0o644,
            )
        };
        if fd < 0 { os::fail() } else { Ok(Self { fd }) }
    }

    pub fn write_all(&mut self, data: &[u8]) -> Result<()> {
        loop {
            let wrote =
                unsafe { libc::write(self.fd, data.as_ptr() as *const libc::c_void, data.len()) };
            if wrote < 0 && os::errno() == libc::EINTR {
                continue;
            }
            return if wrote == data.len() as isize {
                Ok(())
            } else {
                os::fail()
            };
        }
    }
}

impl Drop for Append {
    fn drop(&mut self) {
        unsafe { libc::close(self.fd) };
    }
}
