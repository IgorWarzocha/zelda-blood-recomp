//! Whole-file reads, writes, and crash-safe replacement.

use crate::{Result, os, thread};

const GIB: i64 = 1 << 30;

/// Missing, empty, or over 1 GiB is a failure. The bytes do not include a trailing NUL.
pub fn read_file(path: &str) -> Result<Vec<u8>> {
    let path = os::c_path(path)?;
    let fd = unsafe { libc::open(path.as_ptr(), libc::O_RDONLY | libc::O_CLOEXEC) };
    if fd < 0 {
        return os::fail();
    }
    let mut info = unsafe { std::mem::zeroed() };
    let ok = unsafe { libc::fstat(fd, &mut info) } == 0
        && os::is_reg(info.st_mode)
        && info.st_size > 0
        && info.st_size < GIB;
    let mut buf = if ok {
        vec![0u8; info.st_size as usize]
    } else {
        Vec::new()
    };
    let mut got = 0;
    while ok && got < buf.len() {
        let n = unsafe {
            libc::read(
                fd,
                buf[got..].as_mut_ptr() as *mut libc::c_void,
                buf.len() - got,
            )
        };
        if n < 0 && os::errno() == libc::EINTR {
            continue;
        }
        if n <= 0 {
            break;
        }
        got += n as usize;
    }
    unsafe { libc::close(fd) };
    if ok && got == buf.len() {
        Ok(buf)
    } else {
        Err(crate::Error::Unavailable)
    }
}

/// Creates or truncates. Succeeds only when every byte landed.
pub fn write_file(path: &str, data: &[u8]) -> Result<()> {
    let path = os::c_path(path)?;
    let fd = unsafe {
        libc::open(
            path.as_ptr(),
            libc::O_WRONLY | libc::O_CREAT | libc::O_TRUNC | libc::O_CLOEXEC,
            0o644,
        )
    };
    if fd < 0 {
        return os::fail();
    }
    let wrote = os::write_all(fd, data);
    let closed = os::posix(unsafe { libc::close(fd) });
    wrote.and(closed)
}

/// Renames `from` over `to`.
pub fn replace_file(from: &str, to: &str) -> Result<()> {
    let from_c = os::c_path(from)?;
    let to_c = os::c_path(to)?;
    os::posix(unsafe { libc::rename(from_c.as_ptr(), to_c.as_ptr()) })?;
    os::sync_parent(to);
    Ok(())
}

/// Writes a temporary sibling, flushes it, and renames it over `path`.
pub fn write_file_atomic(path: &str, data: &[u8]) -> Result<()> {
    let existing = os::c_path(path)?;
    if unsafe { libc::access(existing.as_ptr(), libc::W_OK) } != 0 && os::errno() != libc::ENOENT {
        return os::fail();
    }
    let tmp = format!("{path}.{}.{}.tmp", os::pid(), thread::thread_id()?);
    if tmp.len() >= 4096 + 48 {
        return Err(crate::Error::TooLong);
    }
    if let Err(err) = write_file(&tmp, data) {
        let _ = delete_file(&tmp);
        return Err(err);
    }
    let tmp_c = os::c_path(&tmp)?;
    let fd = unsafe { libc::open(tmp_c.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC) };
    let synced = fd >= 0 && unsafe { libc::fsync(fd) } == 0;
    if fd >= 0 {
        unsafe { libc::close(fd) };
    }
    if synced && replace_file(&tmp, path).is_ok() {
        return Ok(());
    }
    let err = os::last_error();
    let _ = delete_file(&tmp);
    Err(err)
}

pub fn flush_file(path: &str) -> Result<()> {
    let path = os::c_path(path)?;
    let fd = unsafe { libc::open(path.as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC) };
    if fd < 0 {
        return os::fail();
    }
    let ok = unsafe { libc::fsync(fd) } == 0;
    unsafe { libc::close(fd) };
    if ok { Ok(()) } else { os::fail() }
}

pub fn delete_file(path: &str) -> Result<()> {
    let path = os::c_path(path)?;
    unsafe { libc::unlink(path.as_ptr()) };
    Ok(())
}

pub fn truncate_file(path: &str, size: u64) -> Result<()> {
    let path = os::c_path(path)?;
    os::posix(unsafe { libc::truncate(path.as_ptr(), size as libc::off_t) })
}
