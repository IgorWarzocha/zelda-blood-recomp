//! Host filesystem calls under the game's save data.

use super::{
    file::{FsStatus, from_errno},
    query::{FsKind, kind},
};
use crate::{Result, os};

pub fn mkdir(path: &str) -> Result<FsStatus> {
    let path = os::c_path(path)?;
    if unsafe { libc::mkdir(path.as_ptr(), 0o755) } == 0 {
        Ok(FsStatus::Ok)
    } else {
        Ok(from_errno(os::errno()))
    }
}

/// An empty directory, or a link to one.
pub fn rmdir(path: &str) -> Result<FsStatus> {
    if kind(path)? == FsKind::Link {
        return unlink(path);
    }
    let path = os::c_path(path)?;
    if unsafe { libc::rmdir(path.as_ptr()) } == 0 {
        Ok(FsStatus::Ok)
    } else {
        Ok(from_errno(os::errno()))
    }
}

/// A file or a link, including a read-only one.
pub fn unlink(path: &str) -> Result<FsStatus> {
    let path = os::c_path(path)?;
    if unsafe { libc::unlink(path.as_ptr()) } == 0 {
        Ok(FsStatus::Ok)
    } else {
        Ok(from_errno(os::errno()))
    }
}

/// Renames a file or directory and never replaces. `durable` waits until the
/// change is on disk.
pub fn rename(from: &str, to: &str, durable: bool) -> Result<FsStatus> {
    let from_c = os::c_path(from)?;
    let to_c = os::c_path(to)?;
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from_c.as_ptr(),
            libc::AT_FDCWD,
            to_c.as_ptr(),
            1u32,
        )
    };
    if rc != 0 {
        let err = os::errno();
        if err != libc::EINVAL && err != libc::ENOSYS {
            return Ok(from_errno(err));
        }
        if kind(to)? != FsKind::Missing {
            return Ok(FsStatus::Exists);
        }
        if unsafe { libc::rename(from_c.as_ptr(), to_c.as_ptr()) } != 0 {
            return Ok(from_errno(os::errno()));
        }
    }
    if durable {
        os::sync_parent(from);
        os::sync_parent(to);
    }
    Ok(FsStatus::Ok)
}

pub fn hard_link(existing: &str, path: &str) -> Result<FsStatus> {
    let existing = os::c_path(existing)?;
    let path = os::c_path(path)?;
    if unsafe { libc::link(existing.as_ptr(), path.as_ptr()) } == 0 {
        Ok(FsStatus::Ok)
    } else {
        Ok(from_errno(os::errno()))
    }
}

/// Hard-link count, or `None` when unknown.
pub fn hard_link_count(path: &str) -> Result<Option<u32>> {
    Ok(os::stat_at(path).ok().map(|info| info.st_nlink as u32))
}

/// Writes a directory's entries to disk, as far as the filesystem allows.
pub fn sync_dir(path: &str) -> Result<()> {
    os::fsync_dir(path);
    Ok(())
}

/// Linux always reports an empty reason.
pub fn busy_reason(_dir: &str, out: &mut [u8]) -> Result<()> {
    if let Some(first) = out.first_mut() {
        *first = 0;
    }
    Ok(())
}

/// Entries of `dir` except `.` and `..`. `visit` returns `false` to stop.
pub fn list_dir<F>(dir: &str, mut visit: F) -> Result<FsStatus>
where
    F: FnMut(&str, FsKind, u64) -> bool,
{
    let dir_c = os::c_path(dir)?;
    let handle = unsafe { libc::opendir(dir_c.as_ptr()) };
    if handle.is_null() {
        return Ok(from_errno(os::errno()));
    }
    let fd = unsafe { libc::dirfd(handle) };
    loop {
        let entry = unsafe { libc::readdir(handle) };
        if entry.is_null() {
            break;
        }
        let name = unsafe { std::ffi::CStr::from_ptr((*entry).d_name.as_ptr()) };
        if name.to_bytes() == b"." || name.to_bytes() == b".." {
            continue;
        }
        let mut info = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstatat(fd, name.as_ptr(), &mut info, libc::AT_SYMLINK_NOFOLLOW) } != 0 {
            continue;
        }
        let kind = if os::is_lnk(info.st_mode) {
            FsKind::Link
        } else if os::is_dir(info.st_mode) {
            FsKind::Dir
        } else {
            FsKind::File
        };
        let size = if kind == FsKind::File {
            info.st_size as u64
        } else {
            0
        };
        if !visit(&os::cstr_lossy(name), kind, size) {
            break;
        }
    }
    unsafe { libc::closedir(handle) };
    Ok(FsStatus::Ok)
}

/// The user's temporary directory, without a trailing separator.
pub fn temp_dir(out: &mut [u8]) -> Result<()> {
    let raw = std::env::var_os("TMPDIR");
    let text = raw
        .as_deref()
        .and_then(|value| value.to_str())
        .filter(|value| !value.is_empty())
        .unwrap_or("/tmp");
    let mut end = text.len();
    while end > 1 && text.as_bytes()[end - 1] == b'/' {
        end -= 1;
    }
    os::write_c_buf(out, &text.as_bytes()[..end])
}
