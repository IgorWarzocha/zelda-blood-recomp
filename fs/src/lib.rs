//! Host filesystem, read-only RomFS, and journaled save transactions.
//!
//! Guest `nn::fs` codes and handle spaces follow `runtime/fs.h`
//! (MacNativeGames, MIT; full licence text in `ipc/LICENSE-MIT` and provenance
//! notes in `ipc/THIRD_PARTY_NOTICES.md`). [`host`] serves profile storage,
//! [`romfs`] reads an index and image supplied by the caller, and [`save`]
//! commits that profile's working copy.

#![forbid(unsafe_code)]

#[cfg(not(unix))]
compile_error!("host file IO uses Linux positional reads");

mod disk;
mod entry;
mod filesystem;
mod handle;
mod id;
mod mode;
mod result;
mod sha256;

pub mod host;
pub mod romfs;
pub mod save;

pub use entry::DirectoryEntry;
pub use filesystem::FileSystem;
pub use handle::{Handle, HandleClass};
pub use id::{APPLICATION_ID, AccountUid, ApplicationId};
pub use mode::{DirectoryMode, EntryKind, OpenMode, WriteOption};
pub use result::{CallError, FsResult, HostFault};
pub use sha256::hash_file;
