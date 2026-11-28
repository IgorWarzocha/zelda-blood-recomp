//! Path queries that are not save-data transactions.

use std::io::{Read, Write};
use std::os::fd::AsRawFd;

use crate::{Result, os};

pub fn file_exists(path: &str) -> Result<bool> {
    Ok(os::stat_at(path)
        .map(|info| !os::is_dir(info.st_mode))
        .unwrap_or(false))
}

pub fn dir_exists(path: &str) -> Result<bool> {
    Ok(os::stat_at(path)
        .map(|info| os::is_dir(info.st_mode))
        .unwrap_or(false))
}

/// Absolute against the working directory, not resolved further.
pub fn full_path(path: &str, out: &mut [u8]) -> Result<()> {
    let text = if path.starts_with('/') {
        path.to_string()
    } else {
        let mut cwd = [0u8; 4096];
        if unsafe { libc::getcwd(cwd.as_mut_ptr() as *mut libc::c_char, cwd.len()) }.is_null() {
            return os::fail();
        }
        let cwd = os::cstr_lossy(unsafe {
            std::ffi::CStr::from_ptr(cwd.as_ptr() as *const libc::c_char)
        });
        format!("{cwd}/{path}")
    };
    os::write_c_buf(out, text.as_bytes())
}

/// Creates every missing directory of `path`, itself included.
pub fn mkdir_all(path: &str) -> Result<()> {
    if path.len() >= 4096 {
        return Err(crate::Error::TooLong);
    }
    let mut buf = path.to_string();
    let bytes = unsafe { buf.as_mut_vec() };
    for index in 1..bytes.len() {
        if bytes[index] == b'/' || bytes[index] == b'\\' {
            bytes[index] = 0;
            mkdir_raw(unsafe { std::ffi::CStr::from_ptr(bytes.as_ptr() as *const libc::c_char) });
            bytes[index] = if path.as_bytes()[index] == b'\\' {
                b'\\'
            } else {
                b'/'
            };
        }
    }
    if let Ok(path) = os::c_path(path) {
        mkdir_raw(path.as_c_str());
    }
    Ok(())
}

fn mkdir_raw(path: &std::ffi::CStr) {
    unsafe { libc::mkdir(path.as_ptr(), 0o755) };
}

/// Byte length, or `None` when missing or unreadable.
pub fn file_size(path: &str) -> Result<Option<u64>> {
    Ok(os::stat_at(path).ok().map(|info| info.st_size as u64))
}

pub fn set_readonly(path: &str, readonly: bool) -> Result<()> {
    let info = os::stat_at(path)?;
    let mode = if readonly {
        info.st_mode & !0o222
    } else {
        info.st_mode | libc::S_IWUSR
    };
    let path = os::c_path(path)?;
    os::posix(unsafe { libc::chmod(path.as_ptr(), mode & 0o7777) })
}

/// Calls `visit` for each file in `dir` whose name ends in `extension`.
pub fn list_extension<F>(dir: &str, extension: &str, mut visit: F) -> Result<()>
where
    F: FnMut(&str) -> bool,
{
    let dir = os::c_path(dir)?;
    let handle = unsafe { libc::opendir(dir.as_ptr()) };
    if handle.is_null() {
        return os::fail();
    }
    loop {
        let entry = unsafe { libc::readdir(handle) };
        if entry.is_null() {
            break;
        }
        let name = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) };
        let name = os::cstr_lossy(name);
        if name.starts_with('.') || !name.ends_with(extension) {
            continue;
        }
        if !visit(&name) {
            break;
        }
    }
    unsafe { libc::closedir(handle) };
    Ok(())
}

/// Last `/` or `\` in `path`.
pub fn last_separator(path: &str) -> Option<usize> {
    path.rfind(['/', '\\'])
}

pub fn sync_stdio(file: &mut (impl Read + Write + AsRawFd)) -> Result<()> {
    file.flush()?;
    os::posix(unsafe { libc::fsync(file.as_raw_fd()) })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FsKind {
    Missing,
    File,
    Dir,
    Link,
}

pub fn kind(path: &str) -> crate::Result<FsKind> {
    match os::lstat_at(path) {
        Ok(info) if os::is_lnk(info.st_mode) => Ok(FsKind::Link),
        Ok(info) if os::is_dir(info.st_mode) => Ok(FsKind::Dir),
        Ok(_) => Ok(FsKind::File),
        Err(_) => Ok(FsKind::Missing),
    }
}
