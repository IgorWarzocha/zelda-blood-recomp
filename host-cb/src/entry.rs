//! Linker-table records and the public view of one registered slot.

use crate::addr::GuestAddr;
use cpu::GuestFn;

/// Overrides added outside the linker table (`MAX_ADDED`).
pub const MAX_ADDED_OVERRIDES: usize = 64;

/// Itanium prefix of `nn::fs`. Those imports block, so the slot is marked blocking.
/// The kernel owns giving up the virtual core; this crate only records the class.
pub const FS_BLOCKING_PREFIX: &str = "_ZN2nn2fs";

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
///
/// `calls` is the counter `hostfn_entry` increments. `original` is the guest
/// definition an observer wraps.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HostSlot {
    name: &'static str,
    function: GuestFn,
    original: Option<GuestAddr>,
    calls: u64,
    blocking: bool,
}

impl HostSlot {
    pub fn new(name: &'static str, function: GuestFn, original: Option<GuestAddr>) -> Self {
        Self::recorded(name, function, original, 0, blocks_virtual_core(name))
    }

    pub(crate) fn recorded(
        name: &'static str,
        function: GuestFn,
        original: Option<GuestAddr>,
        calls: u64,
        blocking: bool,
    ) -> Self {
        Self {
            name,
            function,
            original,
            calls,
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

    pub const fn calls(self) -> u64 {
        self.calls
    }

    pub const fn is_blocking(self) -> bool {
        self.blocking
    }
}

/// One row of `hostfn_report`: a slot whose call count is not zero.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CallCount {
    pub name: &'static str,
    pub calls: u64,
}
