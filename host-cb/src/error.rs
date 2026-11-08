//! Failures of registration, the host-call table, and a host/guest call.

use std::fmt;

use crate::addr::{GuestAddr, MAX_HOST_FNS};
use crate::args::MAX_CALL_ARGS;
use crate::entry::MAX_ADDED_OVERRIDES;
use crate::table::HOST_CALL_LIMIT;

/// Why a host-callback operation did not finish.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// `hostfn_register` after `hostfn_seal`, or `rt_register_host` after the
    /// host-call table is ready.
    AlreadySealed,
    /// More than [`MAX_HOST_FNS`] registrations.
    TooManyHostFns,
    /// The next slot would land on or past [`GuestAddr::RETURN_TO_HOST`].
    WindowFull,
    /// `hostfn_add_override` after the loader has run.
    OverrideAfterLoad,
    /// More than [`MAX_ADDED_OVERRIDES`] probe overrides.
    TooManyAddedOverrides,
    /// `rt_call` with more than [`MAX_CALL_ARGS`] arguments.
    BadArgumentCount,
    /// `rt_original` outside an observer that has a guest definition.
    NotAnObserver { pc: u64 },
    /// Dispatch saw an address with no host-call table entry.
    UnregisteredEntry { pc: u64 },
    /// Address is not a stride-aligned slot below the return sentinel.
    MalformedAddress,
    /// `rt_dispatch` before [`crate::HostRegistry::seal`].
    NotSealed,
    /// `rt_register_host` of an address that is already in the table.
    DuplicateHost,
    /// `rt_register_host` of a null or misaligned address.
    BadHostEntry,
    /// The host-call table already holds [`HOST_CALL_LIMIT`] entries.
    HostTableFull,
    /// Guest code branched to [`GuestAddr::RETURN_TO_HOST`].
    ReturnSentinel { x0: u64 },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::AlreadySealed => write!(f, "hostfn_register after hostfn_seal"),
            Error::TooManyHostFns => {
                write!(
                    f,
                    "hostfn_register: more than {MAX_HOST_FNS} host functions"
                )
            }
            Error::WindowFull => write!(f, "hostfn_register: host-function window full"),
            Error::OverrideAfterLoad => write!(f, "hostfn_add_override after ldr_load"),
            Error::TooManyAddedOverrides => {
                write!(f, "hostfn_add_override: more than {MAX_ADDED_OVERRIDES}")
            }
            Error::BadArgumentCount => write!(f, "rt_call: more than {MAX_CALL_ARGS} arguments"),
            Error::NotAnObserver { pc } => write!(
                f,
                "rt_original at {pc:#x}: not inside an observer with a guest definition"
            ),
            Error::UnregisteredEntry { pc } => {
                write!(f, "no host function registered at {pc:#x}")
            }
            Error::MalformedAddress => {
                write!(f, "address is not a synthetic host-function slot")
            }
            Error::NotSealed => write!(f, "rt_dispatch before the host-call table is sealed"),
            Error::DuplicateHost => write!(f, "rt_register_host: address registered twice"),
            Error::BadHostEntry => write!(f, "rt_register_host: bad entry"),
            Error::HostTableFull => {
                write!(
                    f,
                    "rt_register_host: more than {HOST_CALL_LIMIT} host functions"
                )
            }
            Error::ReturnSentinel { x0 } => write!(
                f,
                "guest code jumped to the host return address {:#x} (x0 {x0:#x})",
                GuestAddr::RETURN_TO_HOST.get()
            ),
        }
    }
}

impl std::error::Error for Error {}
