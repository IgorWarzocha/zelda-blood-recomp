//! Guest NVN entry points and recorded commands.
//!
//! Proc registration follows `nvn_procs.c` (names in `nvn_procs.inc` and
//! `nvn_procs_nvn2.inc`). Strong bodies belong to `nvn_api_core.c`,
//! `nvn_api_obj.c`, `nvn_api_nvn2.c`, and `nvn_ext.c`. Finished command
//! handles follow `nvn_api_cmd.c`, `nvn_api.h`, and `nvn_obj.h`.
//!
//! Guest objects stay in guest memory. This crate names identities and the
//! host-side recording. It does not overlay the in-guest object layouts.
//! Texture storage layout is a separate owner.

#![forbid(unsafe_code)]

pub mod entry;
pub mod record;

pub use entry::{proc_address, register, Error as EntryError, ProcAddress};
pub use record::{
    handle_bytes, handle_live, submit_count, submit_prepare, submit_prepare_async, Body,
    CommandHandle, Error as RecordError, GuestAddr, Op,
};
