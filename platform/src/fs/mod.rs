//! Files and the host filesystem under the game's save data.
//!
//! Paths are UTF-8 and may use either separator. Reads and writes on one
//! [`File`] are positional. Save-data calls return [`FsStatus`].
//! [`FsKind::Link`] is a symbolic link and is never followed.

mod file;
mod query;
mod save;
mod whole;

pub use file::{Append, File, FileId, FsOpen, FsStatus};
pub use query::{
    FsKind, dir_exists, file_exists, file_size, full_path, kind, last_separator, list_extension,
    mkdir_all, set_readonly, sync_stdio,
};
pub use save::{
    busy_reason, hard_link, hard_link_count, list_dir, mkdir, rename, rmdir, sync_dir, temp_dir,
    unlink,
};
pub use whole::{
    delete_file, flush_file, read_file, replace_file, truncate_file, write_file, write_file_atomic,
};
