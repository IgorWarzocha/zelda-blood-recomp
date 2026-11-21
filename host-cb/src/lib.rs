//! Host callback surface.
//!
//! [`GuestAddr`] is the synthetic host-function window. [`HostRegistry`] binds
//! names to slots and dispatches them through the host-call hash table from
//! `runtime/dispatch.c`. The flat module table stays with guest dispatch. The
//! loader owns linked modules; this crate does not map them. Linker sections
//! are not available here: the caller installs the `HOST_OVERRIDE` and
//! `HOST_OBSERVER` tables.
//!
//! Numbers follow `runtime/host.h`, `runtime/hostfn.c`, and `runtime/dispatch.c`
//! (LAS Recomp, MIT, Copyright (c) 2026 Peiikai).
//!
//! `hostfn_register` identifies a binding by name and function address, as the
//! C registry compares `GuestFn` pointers.

#![forbid(unsafe_code)]
#![allow(unknown_lints, unpredictable_function_pointer_comparisons)]

mod addr;
mod args;
mod entry;
mod error;
mod registry;
mod table;

pub use addr::{
    GuestAddr, HOSTFN_BASE, HOSTFN_SIZE, HOSTFN_STRIDE, HostFnAddr, MAX_HOST_FNS,
    RETURN_TO_HOST_NAME,
};
pub use args::{CallArgs, MAX_CALL_ARGS};
pub use entry::{
    CallCount, FS_BLOCKING_PREFIX, HostEntry, HostSlot, HostTable, MAX_ADDED_OVERRIDES,
    blocks_virtual_core,
};
pub use error::Error;
pub use registry::{HostRegistry, RegisteredCall, RegistryPhase};
pub use table::{HOST_CALL_CAP, HOST_CALL_LIMIT, HostCallTarget, host_hash};

const _: () = {
    assert!(MAX_HOST_FNS == HOST_CALL_LIMIT);
};
