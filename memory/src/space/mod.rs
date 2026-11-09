//! Guest map placed by `mem_init`, and the memory SVCs in `runtime/memory.c`.
//!
//! `map` copies bytes between host pointers. `read` uses `process_vm_readv`.
//! `write` stores at the host pointer after refusing a page that is not
//! read-write. The caller serializes the address space; the C runtime holds
//! `lock` across the same critical sections.

mod access;
mod backing;
mod freeze;
mod heap;
mod image;
mod kernel;
mod map;
mod place;
mod query;
mod stack;

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::host::HostMap;
use crate::{
    Error, FREEZE_SIZE, GuestAddr, GuestLayout, HOSTFN_BASE, HOSTFN_SIZE, KERNEL_BASE, KERNEL_SIZE,
    ModuleImage, PAGE_SIZE, Phase, Range,
};

const GIB: u64 = 1 << 30;
const LOW_SEARCH_FROM: u64 = 0x1_0000_0000;
const LOW_SIZE: u64 = 16 * GIB;
const STACK_OFF: u64 = 0x1000_0000;
const STACK_SIZE: u64 = 0x1000_0000;
const HEAP_OFF: u64 = STACK_OFF + STACK_SIZE + 0x1000_0000;
const HEAP_CAP: u64 = 12 * GIB;
const ALIAS_SIZE: u64 = 64 * GIB;
const ALIAS_ALIGN: u64 = 4 * GIB;
const DEFAULT_POOL: u64 = 9 * GIB;
const SYSTEM_RESOURCE_BUDGET: u64 = 32 << 20;
const MAX_STACK_MAPS: usize = 4096;
const WINDOW_ALIGN: u64 = 0x1_0000;
const HEAP_QUANTUM: u64 = 0x20_0000;
const HOLD: Duration = Duration::from_millis(5000);
const KCLASSES: usize = 29;
const KMIN_SHIFT: u32 = 6;
const KCOMMIT: u64 = 0x1_0000;
/// `sizeof(StackMap) * MAX_STACK_MAPS` in the C runtime: three `uint64_t` fields.
const STACK_MAP_BOOK: u64 = MAX_STACK_MAPS as u64 * 24;
const ALIAS_PAGE_BOOK: u64 = ALIAS_SIZE / PAGE_SIZE;

const _: () = {
    assert!(STACK_OFF + STACK_SIZE <= HEAP_OFF);
    assert!(HEAP_OFF + HEAP_CAP <= LOW_SIZE);
    assert!(HEAP_QUANTUM == FREEZE_SIZE);
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Thaw {
    Fault,
    Mem,
    Map,
}

struct StackMap {
    dst: u64,
    src: u64,
    size: u64,
}

struct Module {
    image: ModuleImage,
    perm: Option<Vec<u8>>,
}

struct Kernel {
    free: [u64; KCLASSES],
    bump: u64,
    committed: u64,
}

impl Kernel {
    fn new() -> Self {
        Self {
            free: [0; KCLASSES],
            bump: 0,
            committed: 0,
        }
    }
}

struct Freeze {
    frozen: HashSet<u64>,
    thawed: HashMap<u64, Instant>,
    freezes: u64,
    fault_thaws: u64,
    mem_thaws: u64,
    map_thaws: u64,
}

impl Freeze {
    fn new() -> Self {
        Self {
            frozen: HashSet::new(),
            thawed: HashMap::new(),
            freezes: 0,
            fault_thaws: 0,
            mem_thaws: 0,
            map_thaws: 0,
        }
    }
}

/// Guest address space.
///
/// Owns the fixed map and the memory operations on it.
pub struct AddressSpace {
    phase: Phase,
    layout: GuestLayout,
    /// Bytes reserved at `layout.aslr.base` for the stack and heap block.
    ///
    /// `layout.aslr.size` is the GetInfo span, from that base to [`crate::ADDRESS_LIMIT`].
    block_size: u64,
    mods_lo: u64,
    mods_hi: u64,
    heap_size: u64,
    alias_bytes: u64,
    alias_pages: Vec<u8>,
    stack_maps: Vec<StackMap>,
    modules: Vec<Module>,
    kernel: Kernel,
    freeze: Freeze,
    host: HostMap,
}

impl AddressSpace {
    pub fn unreserved() -> Self {
        Self {
            phase: Phase::Unreserved,
            layout: GuestLayout {
                aslr: Range {
                    base: GuestAddr::new(0),
                    size: 0,
                },
                stack: Range {
                    base: GuestAddr::new(0),
                    size: 0,
                },
                heap: Range {
                    base: GuestAddr::new(0),
                    size: 0,
                },
                alias: Range {
                    base: GuestAddr::new(0),
                    size: 0,
                },
                kernel: Range {
                    base: KERNEL_BASE,
                    size: KERNEL_SIZE,
                },
                hostfn: Range {
                    base: HOSTFN_BASE,
                    size: HOSTFN_SIZE,
                },
                pool: 0,
            },
            block_size: 0,
            mods_lo: 0,
            mods_hi: 0,
            heap_size: 0,
            alias_bytes: 0,
            alias_pages: Vec::new(),
            stack_maps: Vec::new(),
            modules: Vec::new(),
            kernel: Kernel::new(),
            freeze: Freeze::new(),
            host: HostMap::default(),
        }
    }

    pub const fn phase(&self) -> Phase {
        self.phase
    }

    pub(super) fn ready(&self) -> Result<(), Error> {
        if self.phase == Phase::Reserved {
            Ok(())
        } else {
            Err(Error::Unreserved)
        }
    }
}

impl Default for AddressSpace {
    fn default() -> Self {
        Self::unreserved()
    }
}

#[cfg(test)]
impl AddressSpace {
    fn bare(layout: GuestLayout, block_size: u64, mods_lo: u64, mods_hi: u64) -> Self {
        let pages = (layout.alias.size / PAGE_SIZE) as usize;
        let mut space = Self::unreserved();
        space.phase = Phase::Reserved;
        space.layout = layout;
        space.block_size = block_size;
        space.mods_lo = mods_lo;
        space.mods_hi = mods_hi;
        space.alias_pages = vec![0; pages];
        space
    }

    fn adopt(
        layout: GuestLayout,
        block_size: u64,
        mods_lo: u64,
        mods_hi: u64,
        host: HostMap,
    ) -> Self {
        let mut space = Self::bare(layout, block_size, mods_lo, mods_hi);
        space.host = host;
        space
    }
}

#[cfg(test)]
mod tests;
