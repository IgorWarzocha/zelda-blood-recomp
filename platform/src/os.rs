//! Linux calls shared by the platform modules.
//!
//! Each wrapper keeps the errno from the call it just made. Paths are UTF-8
//! with no interior NUL, which is the only form a C string can hold.

use std::ffi::{CStr, CString};

use crate::{Error, Result};

pub fn errno() -> i32 {
    unsafe { *libc::__errno_location() }
}

pub fn clear_errno() {
    unsafe { *libc::__errno_location() = 0 }
}

pub fn last_error() -> Error {
    Error::Os(errno())
}

pub fn fail<T>() -> Result<T> {
    Err(last_error())
}

/// `rc == 0` is success. A `-1` return uses `errno`.
pub fn posix(rc: libc::c_int) -> Result<()> {
    if rc == 0 { Ok(()) } else { fail() }
}

pub fn c_path(path: &str) -> Result<CString> {
    CString::new(path).map_err(|_| Error::Os(libc::EINVAL))
}

/// Writes `bytes` and a trailing NUL. The C callers read these buffers as C strings.
pub fn write_c_buf(out: &mut [u8], bytes: &[u8]) -> Result<()> {
    if bytes.len() >= out.len() {
        return Err(Error::TooLong);
    }
    out[..bytes.len()].copy_from_slice(bytes);
    out[bytes.len()] = 0;
    Ok(())
}

pub fn clock_ns(clock: libc::clockid_t) -> Result<u64> {
    let mut time = unsafe { std::mem::zeroed() };
    posix(unsafe { libc::clock_gettime(clock, &mut time) })?;
    Ok((time.tv_sec as u64).wrapping_mul(1_000_000_000) + time.tv_nsec as u64)
}

pub fn timespec_from_ns(ns: u64) -> libc::timespec {
    libc::timespec {
        tv_sec: (ns / 1_000_000_000) as libc::time_t,
        tv_nsec: (ns % 1_000_000_000) as libc::c_long,
    }
}

pub fn is_dir(mode: libc::mode_t) -> bool {
    mode & libc::S_IFMT == libc::S_IFDIR
}

pub fn is_reg(mode: libc::mode_t) -> bool {
    mode & libc::S_IFMT == libc::S_IFREG
}

pub fn is_lnk(mode: libc::mode_t) -> bool {
    mode & libc::S_IFMT == libc::S_IFLNK
}

pub fn gettid() -> u32 {
    unsafe { libc::syscall(libc::SYS_gettid) as u32 }
}

pub fn pid() -> u32 {
    unsafe { libc::getpid() as u32 }
}

pub fn stat_at(path: &str) -> Result<libc::stat> {
    let path = c_path(path)?;
    let mut info = unsafe { std::mem::zeroed() };
    posix(unsafe { libc::stat(path.as_ptr(), &mut info) })?;
    Ok(info)
}

pub fn lstat_at(path: &str) -> Result<libc::stat> {
    let path = c_path(path)?;
    let mut info = unsafe { std::mem::zeroed() };
    posix(unsafe { libc::lstat(path.as_ptr(), &mut info) })?;
    Ok(info)
}

pub fn read_u64_file(path: &str) -> Option<u64> {
    let text = std::fs::read_to_string(path).ok()?;
    let token = text.split_whitespace().next()?;
    token.parse().ok()
}

pub fn cstr_lossy(text: &CStr) -> std::borrow::Cow<'_, str> {
    String::from_utf8_lossy(text.to_bytes())
}

pub fn write_all(fd: libc::c_int, mut data: &[u8]) -> Result<()> {
    while !data.is_empty() {
        let wrote = unsafe { libc::write(fd, data.as_ptr() as *const libc::c_void, data.len()) };
        if wrote < 0 {
            if errno() == libc::EINTR {
                continue;
            }
            return fail();
        }
        if wrote == 0 {
            return Err(Error::Os(libc::EIO));
        }
        data = &data[wrote as usize..];
    }
    Ok(())
}

pub fn parent_dir(path: &str) -> std::borrow::Cow<'_, str> {
    match path.rfind('/') {
        Some(0) => std::borrow::Cow::Borrowed("/"),
        Some(index) => std::borrow::Cow::Borrowed(&path[..index]),
        None => std::borrow::Cow::Borrowed("."),
    }
}

pub fn fsync_dir(path: &str) {
    let Ok(dir) = c_path(path) else {
        return;
    };
    unsafe {
        let fd = libc::open(
            dir.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        );
        if fd >= 0 {
            libc::fsync(fd);
            libc::close(fd);
        }
    }
}

pub fn sync_parent(path: &str) {
    fsync_dir(&parent_dir(path));
}
