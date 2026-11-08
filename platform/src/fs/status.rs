//! Save-data outcomes. Other processes may open the same files.

use crate::os;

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

pub(crate) fn from_errno(err: i32) -> FsStatus {
    match err {
        libc::ENOENT | libc::ENOTDIR => FsStatus::NotFound,
        libc::EEXIST => FsStatus::Exists,
        libc::ENOTEMPTY => FsStatus::NotEmpty,
        libc::EBUSY | libc::ETXTBSY => FsStatus::Busy,
        _ => FsStatus::Error,
    }
}

pub fn kind(path: &str) -> crate::Result<FsKind> {
    match os::lstat_at(path) {
        Ok(info) if os::is_lnk(info.st_mode) => Ok(FsKind::Link),
        Ok(info) if os::is_dir(info.st_mode) => Ok(FsKind::Dir),
        Ok(_) => Ok(FsKind::File),
        Err(_) => Ok(FsKind::Missing),
    }
}
