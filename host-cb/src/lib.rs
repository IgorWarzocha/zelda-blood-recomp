//! Host callback surface: synthetic host-function window, registry, and dispatch table.
//!
//! [`GuestAddr`] is the synthetic host-function window. [`HostRegistry`] binds
//! names to slots and dispatches them through the host-call hash table.

#![forbid(unsafe_code)]
#![allow(unknown_lints, unpredictable_function_pointer_comparisons)]

mod registry;
mod table;

use std::fmt;

use cpu::GuestFn;

pub use registry::{HostRegistry, RegisteredCall, RegistryPhase};
pub use table::{HOST_CALL_CAP, HOST_CALL_LIMIT, HostCallTarget, host_hash};

/// Guest address. In this runtime it equals the host address.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct GuestAddr(u64);

impl GuestAddr {
    /// `x30` sentinel inside the host-function window (`RT_RET_HOST`).
    /// A guest jump here is fatal. It is not a registered slot.
    pub const RETURN_TO_HOST: Self = Self(0x7020_0ff000);

    pub const fn new(addr: u64) -> Self {
        Self(addr)
    }

    pub const fn get(self) -> u64 {
        self.0
    }

    pub const fn is_return_sentinel(self) -> bool {
        self.0 == Self::RETURN_TO_HOST.0
    }
}

/// Name `hostfn_name` returns for [`GuestAddr::RETURN_TO_HOST`].
pub const RETURN_TO_HOST_NAME: &str = "<return to host>";

/// Start of the synthetic host-function window (`RT_HOSTFN_BASE`).
pub const HOSTFN_BASE: GuestAddr = GuestAddr::new(0x70_2000_0000);

/// Byte length of that window (`RT_HOSTFN_SIZE`). Guest code cannot read it.
pub const HOSTFN_SIZE: u64 = 0x10_0000;

/// Bytes between synthetic slot addresses. Slot `i` is `HOSTFN_BASE + 16 * i`.
pub const HOSTFN_STRIDE: u64 = 16;

/// `hostfn.c` `MAX_HOSTFN`. `dispatch.c` holds half of its host-function cap.
pub const MAX_HOST_FNS: usize = 4096;

/// `rt_call` takes at most eight arguments, each a `u64` in `x0`..`x7`.
pub const MAX_CALL_ARGS: usize = 8;

/// Overrides added outside the linker table (`MAX_ADDED`).
pub const MAX_ADDED_OVERRIDES: usize = 64;

/// Itanium prefix of `nn::fs`. Those imports block, so the slot is marked blocking.
pub const FS_BLOCKING_PREFIX: &str = "_ZN2nn2fs";

const _: () = {
    let last = HOSTFN_BASE.get() + HOSTFN_STRIDE * (MAX_HOST_FNS as u64 - 1);
    assert!(last < GuestAddr::RETURN_TO_HOST.get());
    assert!(GuestAddr::RETURN_TO_HOST.get() < HOSTFN_BASE.get() + HOSTFN_SIZE);
    assert!(MAX_HOST_FNS == HOST_CALL_LIMIT);
    assert!(MAX_CALL_ARGS == 8);
};

/// Synthetic address of one registered host function.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct HostFnAddr(GuestAddr);

impl HostFnAddr {
    pub const fn from_index(index: u32) -> Result<Self, Error> {
        if index as usize >= MAX_HOST_FNS {
            return Err(Error::TooManyHostFns);
        }
        let raw = HOSTFN_BASE.get() + HOSTFN_STRIDE * index as u64;
        if raw >= GuestAddr::RETURN_TO_HOST.get() {
            return Err(Error::WindowFull);
        }
        Ok(Self(GuestAddr::new(raw)))
    }

    pub const fn try_from_guest(addr: GuestAddr) -> Result<Self, Error> {
        let raw = addr.get();
        let base = HOSTFN_BASE.get();
        if raw < base || raw >= GuestAddr::RETURN_TO_HOST.get() || (raw - base) % HOSTFN_STRIDE != 0
        {
            return Err(Error::MalformedAddress);
        }
        let index = (raw - base) / HOSTFN_STRIDE;
        if index >= MAX_HOST_FNS as u64 {
            return Err(Error::TooManyHostFns);
        }
        Ok(Self(addr))
    }

    pub const fn get(self) -> GuestAddr {
        self.0
    }

    pub const fn index(self) -> u32 {
        ((self.0.get() - HOSTFN_BASE.get()) / HOSTFN_STRIDE) as u32
    }
}

pub(crate) fn slot_index(pc: u64) -> Option<usize> {
    let addr = HostFnAddr::try_from_guest(GuestAddr::new(pc)).ok()?;
    Some(addr.index() as usize)
}

/// Arguments for one host-to-guest call. Length is at most [`MAX_CALL_ARGS`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CallArgs {
    values: [u64; MAX_CALL_ARGS],
    len: u8,
}

impl CallArgs {
    pub fn new(args: &[u64]) -> Result<Self, Error> {
        if args.len() > MAX_CALL_ARGS {
            return Err(Error::BadArgumentCount);
        }
        let mut values = [0; MAX_CALL_ARGS];
        values[..args.len()].copy_from_slice(args);
        Ok(Self {
            values,
            len: args.len() as u8,
        })
    }

    pub const fn len(self) -> usize {
        self.len as usize
    }

    pub const fn is_empty(self) -> bool {
        self.len == 0
    }

    pub fn as_slice(&self) -> &[u64] {
        &self.values[..self.len as usize]
    }
}

pub fn blocks_virtual_core(symbol: &str) -> bool {
    if symbol.starts_with(FS_BLOCKING_PREFIX) {
        return true;
    }
    // The working runtime releases the core around these NVN host waits and
    // resource operations. GPU fences and shader translation must not pin a
    // virtual core while another native guest worker is runnable.
    matches!(
        symbol.strip_prefix("nvn:").unwrap_or(symbol),
        "nvnMemoryPoolInitialize"
            | "nvnMemoryPoolFinalize"
            | "nvnMemoryPoolMapVirtual"
            | "nvnQueueSubmitCommands"
            | "nvnQueuePresentTexture"
            | "nvnQueueFinish"
            | "nvnQueueWaitSync"
            | "nvnSyncWait"
            | "nvnProgramSetShaders"
            | "nvnProgramSetShadersExt"
            | "nvnProgramInitializeFromBuilder"
            | "nvnWindowAcquireTexture"
            | "nvnTextureReadTexels"
            | "nvnTextureReadTexelsStrided"
            | "nvnTextureWriteTexels"
            | "nvnTextureWriteTexelsStrided"
    )
}

/// One linker-table record (`RtHostEntry`): symbol plus [`GuestFn`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HostEntry {
    pub name: &'static str,
    pub function: GuestFn,
}

/// Which linked table `hostfn_table_size` / `hostfn_table_name` walk.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum HostTable {
    /// `HOST_OVERRIDE`. Replaces the symbol in every module relocation.
    Overrides,
    /// `HOST_OBSERVER`. Jump-slot only. The function calls `rt_original`.
    Observers,
}

/// One registered host function.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HostSlot {
    name: &'static str,
    function: GuestFn,
    original: Option<GuestAddr>,
    blocking: bool,
}

impl HostSlot {
    pub fn new(name: &'static str, function: GuestFn, original: Option<GuestAddr>) -> Self {
        Self::recorded(name, function, original, blocks_virtual_core(name))
    }

    pub(crate) fn recorded(
        name: &'static str,
        function: GuestFn,
        original: Option<GuestAddr>,
        blocking: bool,
    ) -> Self {
        Self {
            name,
            function,
            original,
            blocking,
        }
    }

    pub const fn name(self) -> &'static str {
        self.name
    }

    pub const fn function(self) -> GuestFn {
        self.function
    }

    pub const fn original(self) -> Option<GuestAddr> {
        self.original
    }

    pub const fn is_blocking(self) -> bool {
        self.blocking
    }
}

/// Why a host-callback operation did not finish.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    AlreadySealed,
    TooManyHostFns,
    WindowFull,
    OverrideAfterLoad,
    TooManyAddedOverrides,
    BadArgumentCount,
    NotAnObserver { pc: u64 },
    UnregisteredEntry { pc: u64 },
    MalformedAddress,
    NotSealed,
    DuplicateHost,
    BadHostEntry,
    HostTableFull,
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
