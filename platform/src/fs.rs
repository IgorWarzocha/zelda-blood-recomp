//! Files and the host filesystem under the game's save data.
//!
//! Paths are UTF-8 and may use either separator. Reads and writes on one
//! [`File`] are positional, so any thread may use one handle together.
//! Save-data calls return [`FsStatus`] because other processes may open the
//! same files. [`FsKind::Link`] is a symbolic link and is never followed.

use std::io::{Read, Write};

use crate::{pending, Result};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FsStatus {
    Ok,
    NotFound,
    Exists,
    NotEmpty,
    Busy,
    Error,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FsKind {
    Missing,
    File,
    Dir,
    Link,
}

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

/// Read-only file opened for positional reads.
#[derive(Debug)]
pub struct File {
    _private: (),
}

/// A save-data open that reached the filesystem.
pub enum FsOpen {
    Opened(File),
    /// The path was found or rejected. [`FsStatus::Ok`] is not used here.
    Rejected(FsStatus),
}

impl File {
    pub fn open(_path: &str) -> Result<Self> {
        pending()
    }

    /// Bypasses the file cache. Offsets, sizes, and buffers must be sector-aligned.
    pub fn open_unbuffered(_path: &str) -> Result<Self> {
        pending()
    }

    /// Existing file. `write` selects read-write.
    pub fn open_fs(_path: &str, _write: bool) -> Result<FsOpen> {
        pending()
    }

    /// New file for writing. [`FsStatus::Exists`] when something is already there.
    pub fn create_fs(_path: &str) -> Result<FsOpen> {
        pending()
    }

    pub fn close(self) -> Result<()> {
        pending()
    }

    /// Bytes read at `offset`. Zero is end of file.
    ///
    /// An I/O error and a kernel refusal to write into `buf` (a read-only page)
    /// are both failures of this call once it is implemented.
    pub fn pread(&self, _buf: &mut [u8], _offset: u64) -> Result<usize> {
        pending()
    }

    pub fn pwrite(&self, _buf: &[u8], _offset: u64) -> Result<usize> {
        pending()
    }

    pub fn set_size(&self, _size: u64) -> Result<FsStatus> {
        pending()
    }

    pub fn sync_data(&self) -> Result<()> {
        pending()
    }

    pub fn id(&self) -> Result<FileId> {
        pending()
    }

    /// Read-only view of the whole file, kept until process exit.
    pub fn map(&self) -> Result<&'static [u8]> {
        pending()
    }
}

/// A file that only grows. Each write lands whole at the end, from any thread,
/// and reaches the file even if the process dies immediately after.
#[derive(Debug)]
pub struct Append {
    _private: (),
}

impl Append {
    /// Creates or truncates `path`.
    pub fn open(_path: &str) -> Result<Self> {
        pending()
    }

    pub fn write_all(&mut self, _data: &[u8]) -> Result<()> {
        pending()
    }
}

pub fn file_exists(_path: &str) -> Result<bool> {
    pending()
}

pub fn dir_exists(_path: &str) -> Result<bool> {
    pending()
}

/// Absolute against the working directory, not resolved further.
pub fn full_path(_path: &str, _out: &mut [u8]) -> Result<()> {
    pending()
}

/// Creates every missing directory of `path`, itself included.
pub fn mkdir_all(_path: &str) -> Result<()> {
    pending()
}

/// Whole file, with a trailing NUL in the C layer. Missing, empty, or over 1 GiB
/// is a failure. The returned bytes do not include a trailing NUL.
pub fn read_file(_path: &str) -> Result<Vec<u8>> {
    pending()
}

/// Creates or truncates. Succeeds only when every byte landed.
pub fn write_file(_path: &str, _data: &[u8]) -> Result<()> {
    pending()
}

/// Renames `from` over `to`.
pub fn replace_file(_from: &str, _to: &str) -> Result<()> {
    pending()
}

/// Writes a temporary sibling, flushes it, and renames it over `path`.
/// A crash leaves the old file or the new one.
pub fn write_file_atomic(_path: &str, _data: &[u8]) -> Result<()> {
    pending()
}

pub fn flush_file(_path: &str) -> Result<()> {
    pending()
}

pub fn sync_stdio(_file: &mut (impl Read + Write)) -> Result<()> {
    let _ = _file;
    pending()
}

pub fn delete_file(_path: &str) -> Result<()> {
    pending()
}

pub fn truncate_file(_path: &str, _size: u64) -> Result<()> {
    pending()
}

/// Byte length, or `None` when missing or unreadable.
pub fn file_size(_path: &str) -> Result<Option<u64>> {
    pending()
}

pub fn set_readonly(_path: &str, _readonly: bool) -> Result<()> {
    pending()
}

/// Calls `visit` for each file in `dir` whose name ends in `extension`.
/// The name has no directory part. `visit` returns `false` to stop.
pub fn list_extension<F>(_dir: &str, _extension: &str, _visit: F) -> Result<()>
where
    F: FnMut(&str) -> bool,
{
    pending()
}

pub fn kind(_path: &str) -> Result<FsKind> {
    pending()
}

pub fn mkdir(_path: &str) -> Result<FsStatus> {
    pending()
}

/// An empty directory, or a link to one.
pub fn rmdir(_path: &str) -> Result<FsStatus> {
    pending()
}

/// A file or a link, including a read-only one.
pub fn unlink(_path: &str) -> Result<FsStatus> {
    pending()
}

/// Renames a file or directory and never replaces. `durable` waits until the
/// change is on disk.
pub fn rename(_from: &str, _to: &str, _durable: bool) -> Result<FsStatus> {
    pending()
}

pub fn hard_link(_existing: &str, _path: &str) -> Result<FsStatus> {
    pending()
}

/// Hard-link count, or `None` when unknown.
pub fn hard_link_count(_path: &str) -> Result<Option<u32>> {
    pending()
}

/// Writes a directory's entries to disk, as far as the filesystem allows.
pub fn sync_dir(_path: &str) -> Result<()> {
    pending()
}

/// Why `dir` could not be renamed. Linux always reports an empty reason.
pub fn busy_reason(_dir: &str, _out: &mut [u8]) -> Result<()> {
    pending()
}

/// Entries of `dir` except `.` and `..`. `visit` returns `false` to stop.
pub fn list_dir<F>(_dir: &str, _visit: F) -> Result<FsStatus>
where
    F: FnMut(&str, FsKind, u64) -> bool,
{
    pending()
}

/// The user's temporary directory, without a trailing separator.
pub fn temp_dir(_out: &mut [u8]) -> Result<()> {
    pending()
}

/// Last `/` or `\` in `path`.
pub fn last_separator(path: &str) -> Option<usize> {
    path.rfind(['/', '\\'])
}
