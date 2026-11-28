//! Positional reads and writes. Any thread may use one handle together.

use std::os::fd::RawFd;

use crate::{Result, os};

/// What changes when a file is replaced or written.
///
/// On Linux, `create_time` is the status-change time.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FileId {
    pub volume: u64,
    pub file_id: u64,
    pub size: u64,
    pub write_time: u64,
    pub create_time: u64,
}

/// A save-data open that reached the filesystem.
pub enum FsOpen {
    Opened(File),
    /// The path was found or rejected. [`FsStatus::Ok`] is not used here.
    Rejected(FsStatus),
}

/// Read-only file opened for positional reads.
#[derive(Debug)]
pub struct File {
    fd: RawFd,
}

impl File {
    pub fn open(path: &str) -> Result<Self> {
        Self::from_fd(open_fd(path, libc::O_RDONLY | libc::O_CLOEXEC, 0)?)
    }

    /// Bypasses the file cache. Offsets, sizes, and buffers must be sector-aligned.
    pub fn open_unbuffered(path: &str) -> Result<Self> {
        Self::from_fd(open_fd(
            path,
            libc::O_RDONLY | libc::O_CLOEXEC | libc::O_DIRECT,
            0,
        )?)
    }

    /// Existing file. `write` selects read-write.
    pub fn open_fs(path: &str, write: bool) -> Result<FsOpen> {
        let flags = if write { libc::O_RDWR } else { libc::O_RDONLY } | libc::O_CLOEXEC;
        let fd = match open_fd(path, flags, 0) {
            Ok(fd) => fd,
            Err(err) => return Ok(rejected(err)),
        };
        let mut info = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(fd, &mut info) } != 0 || !os::is_reg(info.st_mode) {
            unsafe { libc::close(fd) };
            return Ok(FsOpen::Rejected(FsStatus::NotFound));
        }
        Ok(FsOpen::Opened(File { fd }))
    }

    /// New file for writing. [`FsStatus::Exists`] when something is already there.
    pub fn create_fs(path: &str) -> Result<FsOpen> {
        match open_fd(
            path,
            libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_CLOEXEC,
            0o644,
        ) {
            Ok(fd) => Ok(FsOpen::Opened(File { fd })),
            Err(err) => Ok(rejected(err)),
        }
    }

    pub fn close(self) -> Result<()> {
        let fd = self.fd;
        std::mem::forget(self);
        os::posix(unsafe { libc::close(fd) })
    }

    /// Bytes read at `offset`. Zero is end of file.
    pub fn pread(&self, buf: &mut [u8], offset: u64) -> Result<usize> {
        positioned(
            self.fd,
            buf.as_mut_ptr() as *mut libc::c_void,
            buf.len(),
            offset,
            true,
        )
    }

    pub fn pwrite(&self, buf: &[u8], offset: u64) -> Result<usize> {
        positioned(
            self.fd,
            buf.as_ptr() as *mut libc::c_void,
            buf.len(),
            offset,
            false,
        )
    }

    pub fn set_size(&self, size: u64) -> Result<FsStatus> {
        if unsafe { libc::ftruncate(self.fd, size as libc::off_t) } == 0 {
            Ok(FsStatus::Ok)
        } else {
            Ok(from_errno(os::errno()))
        }
    }

    pub fn sync_data(&self) -> Result<()> {
        os::posix(unsafe { libc::fsync(self.fd) })
    }

    pub fn id(&self) -> Result<FileId> {
        let mut info = unsafe { std::mem::zeroed() };
        os::posix(unsafe { libc::fstat(self.fd, &mut info) })?;
        Ok(FileId {
            volume: info.st_dev as u64,
            file_id: info.st_ino as u64,
            size: info.st_size as u64,
            write_time: stamp(info.st_mtime, info.st_mtime_nsec),
            create_time: stamp(info.st_ctime, info.st_ctime_nsec),
        })
    }

    /// Read-only view of the whole file, kept until process exit.
    pub fn map(&self) -> Result<&'static [u8]> {
        let mut info = unsafe { std::mem::zeroed() };
        os::posix(unsafe { libc::fstat(self.fd, &mut info) })?;
        if info.st_size <= 0 {
            return Err(crate::Error::Unavailable);
        }
        let len = info.st_size as usize;
        let view = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_SHARED,
                self.fd,
                0,
            )
        };
        if view == libc::MAP_FAILED {
            return os::fail();
        }
        Ok(unsafe { std::slice::from_raw_parts(view as *const u8, len) })
    }

    fn from_fd(fd: RawFd) -> Result<Self> {
        Ok(Self { fd })
    }
}

impl Drop for File {
    fn drop(&mut self) {
        unsafe { libc::close(self.fd) };
    }
}

fn open_fd(path: &str, flags: libc::c_int, mode: libc::mode_t) -> Result<RawFd> {
    let path = os::c_path(path)?;
    let fd = unsafe { libc::open(path.as_ptr(), flags, mode) };
    if fd < 0 { os::fail() } else { Ok(fd) }
}

fn rejected(err: crate::Error) -> FsOpen {
    let code = match err {
        crate::Error::Os(code) => code,
        _ => libc::EIO,
    };
    FsOpen::Rejected(from_errno(code))
}

fn positioned(
    fd: RawFd,
    buf: *mut libc::c_void,
    len: usize,
    offset: u64,
    read: bool,
) -> Result<usize> {
    loop {
        let n = unsafe {
            if read {
                libc::pread(fd, buf, len, offset as libc::off_t)
            } else {
                libc::pwrite(fd, buf, len, offset as libc::off_t)
            }
        };
        if n >= 0 {
            return Ok(n as usize);
        }
        if os::errno() != libc::EINTR {
            return os::fail();
        }
    }
}

fn stamp(sec: libc::time_t, nsec: i64) -> u64 {
    (sec as u64)
        .wrapping_mul(1_000_000_000)
        .wrapping_add(nsec as u64)
}

/// An append-only descriptor. Each write uses one `O_APPEND` syscall.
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FsStatus {
    Ok,
    NotFound,
    Exists,
    NotEmpty,
    Busy,
    Error,
}

pub(crate) fn from_errno(err: i32) -> FsStatus {
    match err {
        libc::ENOENT | libc::ENOTDIR => FsStatus::NotFound,
        libc::EEXIST => FsStatus::Exists,
        libc::ENOTEMPTY => FsStatus::NotEmpty,
        libc::EBUSY | libc::ETXTBSY => FsStatus::Busy,
        _ => FsStatus::Error,
    }
}
