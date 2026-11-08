//! Guest map placed by `mem_init`, and the memory SVCs in `runtime/memory.c`.
//!
//! `map` copies bytes between host pointers. `read` uses `process_vm_readv`.
//! `write` stores at the host pointer after refusing a page that is not
//! read-write. The caller serializes the address space; the C runtime holds
//! `lock` across the same critical sections.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::host::{self, HostMap, HostState, Protect};
use crate::{
    info_id, Error, FreezeStats, GuestAddr, GuestLayout, MemoryAttr, MemoryInfo, MemoryState,
    ModuleImage, Permission, Phase, Range, SvcResult, ADDRESS_LIMIT, FREEZE_SIZE, HOSTFN_BASE,
    HOSTFN_SIZE, KERNEL_BASE, KERNEL_SIZE, PAGE_SIZE,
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
    /// `layout.aslr.size` is the GetInfo span, from that base to [`ADDRESS_LIMIT`].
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

    /// Reserve every region (`mem_init`).
    ///
    /// `modules` is the layout in load order, non-empty. The window runs from
    /// the first base through the 64 KiB alignment of the last end and must
    /// finish at or before the kernel region. `pool` is `TOTK_APP_POOL`;
    /// `None` uses 9 GiB plus `heap_extra` (`res_heap_extra_bytes`).
    ///
    /// A second call after success does nothing. A collision returns
    /// [`Error::RegionTaken`] instead of re-executing the process.
    pub fn reserve(
        &mut self,
        modules: &[Range],
        pool: Option<u64>,
        heap_extra: u64,
    ) -> Result<(), Error> {
        if self.phase == Phase::Reserved {
            return Ok(());
        }
        let reserved = self.try_reserve(modules, pool, heap_extra);
        if reserved.is_err() {
            self.host = HostMap::default();
            self.alias_pages.clear();
            self.phase = Phase::Unreserved;
        }
        reserved
    }

    /// Publish loader records (`RtLoaded`). Call after [`Self::reserve`] and
    /// before the guest changes heap size, so `image_bytes` matches `memory.c`.
    pub fn bind_modules(&mut self, modules: &[ModuleImage]) -> Result<(), Error> {
        self.ready()?;
        let mut bound = Vec::with_capacity(modules.len());
        for image in modules {
            if image.size == 0
                || image.size % PAGE_SIZE != 0
                || image.data_off > image.size
                || image.data_off % PAGE_SIZE != 0
                || image.text_end > image.size
            {
                return Err(Error::Window);
            }
            let base = image.base.get();
            let end = base.checked_add(image.size).ok_or(Error::Window)?;
            if base < self.mods_lo || end > self.mods_hi {
                return Err(Error::Window);
            }
            bound.push(Module {
                image: *image,
                perm: None,
            });
        }
        self.modules = bound;
        Ok(())
    }

    /// Placed regions (`mem_layout`).
    pub fn layout(&self) -> Result<GuestLayout, Error> {
        self.ready()?;
        Ok(self.layout)
    }

    /// SetHeapSize (0x01). Success is the heap base.
    pub fn set_heap_size(&mut self, size: u64) -> Result<GuestAddr, Error> {
        self.ready()?;
        if size > self.layout.heap.size
            || size % HEAP_QUANTUM != 0
            || size.saturating_add(self.image_bytes()) > self.layout.pool
        {
            return Err(Error::HeapSize(SvcResult::INVALID_STATE));
        }
        let base = self.layout.heap.base.get();
        if size > self.heap_size {
            self.commit(base + self.heap_size, size - self.heap_size, "heap")?;
        }
        if size < self.heap_size {
            self.decommit(base + size, self.heap_size - size, "heap")?;
        }
        self.heap_size = size;
        Ok(self.layout.heap.base)
    }

    /// SetMemoryPermission (0x02).
    pub fn set_permission(
        &mut self,
        addr: GuestAddr,
        size: u64,
        perm: Permission,
    ) -> Result<SvcResult, Error> {
        self.ready()?;
        let a = addr.get();
        if a & (PAGE_SIZE - 1) != 0 {
            return Ok(SvcResult::INVALID_ADDRESS);
        }
        if size == 0 || size & (PAGE_SIZE - 1) != 0 {
            return Ok(SvcResult::INVALID_SIZE);
        }
        let perm_byte = match perm {
            Permission::None => 0u8,
            Permission::Read => 1,
            Permission::ReadWrite => 3,
            Permission::ReadExecute => return Ok(SvcResult::INVALID_NEW_PERMISSION),
        };
        let Some(index) = self.module_data(a, size) else {
            return Ok(SvcResult::INVALID_STATE);
        };
        let start = self.perm_index(index, a);
        let count = (size / PAGE_SIZE) as usize;
        let lock = MemoryAttr::PERMISSION_LOCKED.get() as u8;
        let old = {
            let table = self.perm_vec(index);
            if table[start..start + count]
                .iter()
                .any(|byte| byte & lock != 0)
            {
                return Ok(SvcResult::INVALID_STATE);
            }
            let old = table[start..start + count].to_vec();
            table[start..start + count].fill(perm_byte);
            old
        };
        let protect = match perm {
            Permission::ReadWrite => Protect::ReadWrite,
            Permission::Read => Protect::Read,
            Permission::None | Permission::ReadExecute => Protect::None,
        };
        if let Err(error) = self.protect(a, size, protect, "module data") {
            self.perm_vec(index)[start..start + count].copy_from_slice(&old);
            return Err(error);
        }
        Ok(SvcResult::OK)
    }

    /// SetMemoryAttribute (0x03). The only accepted attribute is the RELRO lock.
    pub fn set_attribute(
        &mut self,
        addr: GuestAddr,
        size: u64,
        mask: MemoryAttr,
        attr: MemoryAttr,
    ) -> Result<SvcResult, Error> {
        self.ready()?;
        let a = addr.get();
        if a & (PAGE_SIZE - 1) != 0 {
            return Ok(SvcResult::INVALID_ADDRESS);
        }
        if size == 0 || size & (PAGE_SIZE - 1) != 0 {
            return Ok(SvcResult::INVALID_SIZE);
        }
        if mask != MemoryAttr::PERMISSION_LOCKED || attr != MemoryAttr::PERMISSION_LOCKED {
            return Ok(SvcResult::INVALID_NEW_PERMISSION);
        }
        let Some(index) = self.module_data(a, size) else {
            return Ok(SvcResult::INVALID_STATE);
        };
        let start = self.perm_index(index, a);
        let count = (size / PAGE_SIZE) as usize;
        let lock = MemoryAttr::PERMISSION_LOCKED.get() as u8;
        let table = self.perm_vec(index);
        for byte in &mut table[start..start + count] {
            *byte |= lock;
        }
        Ok(SvcResult::OK)
    }

    /// MapMemory (0x04). Copies `size` bytes from `src` to `dst`, then makes `src` inaccessible.
    ///
    /// The copy is `memcpy` between the two host addresses, as in `stack_move`.
    pub fn map(&mut self, dst: GuestAddr, src: GuestAddr, size: u64) -> Result<SvcResult, Error> {
        self.stack_move(false, dst.get(), src.get(), size)
    }

    /// UnmapMemory (0x05). Copies the stack contents back to `src`.
    pub fn unmap(&mut self, dst: GuestAddr, src: GuestAddr, size: u64) -> Result<SvcResult, Error> {
        self.stack_move(true, dst.get(), src.get(), size)
    }

    /// QueryMemory (0x06).
    pub fn query(&self, addr: GuestAddr) -> Result<MemoryInfo, Error> {
        self.ready()?;
        Ok(self.query_addr(addr.get()))
    }

    /// MapPhysicalMemory (0x2C). Maps only the still-unmapped pages of the alias range.
    pub fn map_physical(&mut self, addr: GuestAddr, size: u64) -> Result<SvcResult, Error> {
        self.alias_map(false, addr.get(), size)
    }

    /// UnmapPhysicalMemory (0x2D).
    pub fn unmap_physical(&mut self, addr: GuestAddr, size: u64) -> Result<SvcResult, Error> {
        self.alias_map(true, addr.get(), size)
    }

    /// GetInfo for a memory id. `Ok(None)` means the id is not a memory id.
    pub fn info(&self, id: u32) -> Result<Option<u64>, Error> {
        self.ready()?;
        let value = match id {
            info_id::ALIAS_REGION_ADDRESS => self.layout.alias.base.get(),
            info_id::ALIAS_REGION_SIZE => self.layout.alias.size,
            info_id::HEAP_REGION_ADDRESS => self.layout.heap.base.get(),
            info_id::HEAP_REGION_SIZE => self.layout.heap.size,
            info_id::TOTAL_MEMORY_SIZE | info_id::TOTAL_NON_SYSTEM_MEMORY_SIZE => self.layout.pool,
            info_id::USED_MEMORY_SIZE | info_id::USED_NON_SYSTEM_MEMORY_SIZE => {
                self.image_bytes() + self.heap_size + self.alias_bytes
            }
            info_id::ASLR_REGION_ADDRESS => self.layout.aslr.base.get(),
            info_id::ASLR_REGION_SIZE => self.layout.aslr.size,
            info_id::STACK_REGION_ADDRESS => self.layout.stack.base.get(),
            info_id::STACK_REGION_SIZE => self.layout.stack.size,
            info_id::SYSTEM_RESOURCE_SIZE_TOTAL => SYSTEM_RESOURCE_BUDGET,
            info_id::SYSTEM_RESOURCE_SIZE_USED => STACK_MAP_BOOK + ALIAS_PAGE_BOOK,
            info_id::ALIAS_REGION_EXTRA_SIZE => 0,
            _ => return Ok(None),
        };
        Ok(Some(value))
    }

    /// Zeroed guest-visible allocation in the kernel region (`mem_kernel_alloc`).
    #[allow(unsafe_code)]
    pub fn kernel_alloc(&mut self, size: u64, align: u64) -> Result<GuestAddr, Error> {
        self.ready()?;
        if align > KCOMMIT || align & align.wrapping_sub(1) != 0 {
            return Err(Error::BadAlign { align });
        }
        let want = size.max(align);
        let class = kclass(if want == 0 { 1 } else { want }).ok_or(Error::TooLarge { size })?;
        let bytes = 1u64 << (class as u32 + KMIN_SHIFT);
        let align_to = if bytes < KCOMMIT { bytes } else { KCOMMIT };
        let region = self.layout.kernel.base.get();
        let region_end = region + self.layout.kernel.size;
        let addr = if self.kernel.free[class] != 0 {
            let found = self.kernel.free[class];
            // The next link is the first word of the freed block, as in `KFree`.
            let next = unsafe { host::load_u64(found) };
            self.kernel.free[class] = next;
            found
        } else {
            let start = if self.kernel.bump == 0 {
                region
            } else {
                self.kernel.bump
            };
            let aligned = align_up(start, align_to).ok_or(Error::Exhausted)?;
            let block_end = aligned.checked_add(bytes).ok_or(Error::Exhausted)?;
            if block_end > region_end {
                return Err(Error::Exhausted);
            }
            let mut committed = if self.kernel.committed == 0 {
                region
            } else {
                self.kernel.committed
            };
            let need = align_up(block_end, KCOMMIT).ok_or(Error::Exhausted)?;
            if need > committed {
                self.commit(committed, need - committed, "kernel region")?;
                committed = need;
            }
            self.kernel.committed = committed;
            self.kernel.bump = block_end;
            aligned
        };
        let zeros = if size == 0 { 1 } else { size };
        self.host.zero(addr, zeros).map_err(|_| Error::Host {
            what: "kernel region",
            addr,
            size: zeros,
        })?;
        Ok(GuestAddr::new(addr))
    }

    /// Return a kernel-region block (`mem_kernel_free`). Address 0 is a no-op.
    ///
    /// The block returns to the class of `size`, and the free-list link is
    /// stored in its first word. Freeing a block that was allocated with a
    /// larger alignment into this smaller class leaves the rest of that block
    /// unused, as in `memory.c`.
    #[allow(unsafe_code)]
    pub fn kernel_free(&mut self, addr: GuestAddr, size: u64) -> Result<(), Error> {
        self.ready()?;
        let raw = addr.get();
        if raw == 0 {
            return Ok(());
        }
        let region = self.layout.kernel.base.get();
        if raw.wrapping_sub(region) >= self.layout.kernel.size {
            return Err(Error::NotKernel { addr: raw });
        }
        let class = kclass(if size == 0 { 1 } else { size }).ok_or(Error::TooLarge { size })?;
        unsafe { host::store_u64(raw, self.kernel.free[class]) };
        self.kernel.free[class] = raw;
        Ok(())
    }

    /// Pages written since the last reset (`mem_written_pages`).
    ///
    /// Fills `pages` with 4 KiB addresses, at most `pages.len()`. A page past
    /// that stays reported. The range must lie in the stack/heap block or the
    /// alias region; otherwise the result is `u64::MAX`.
    ///
    /// Writes through [`Self::write`], [`Self::map`], and [`Self::unmap`] set
    /// the bit. A raw [`GuestAddr`] store does not: the C runtime sees those
    /// through the kernel write watch, which this crate does not install.
    pub fn written_pages(
        &mut self,
        addr: GuestAddr,
        size: u64,
        pages: &mut [GuestAddr],
    ) -> Result<u64, Error> {
        self.collect_written(addr.get(), size, pages, true)
    }

    /// Same as [`Self::written_pages`] without resetting the watch (`mem_written_peek`).
    pub fn written_peek(
        &mut self,
        addr: GuestAddr,
        size: u64,
        pages: &mut [GuestAddr],
    ) -> Result<u64, Error> {
        self.collect_written(addr.get(), size, pages, false)
    }

    /// Copy `out.len()` bytes from `addr` (`plat_mem_read`).
    ///
    /// Uses `process_vm_readv` on this process. Failure means the host mapping
    /// cannot be read; it does not fault. A short read can leave a prefix in `out`.
    #[allow(clippy::unused_self)]
    pub fn read(&self, addr: GuestAddr, out: &mut [u8]) -> Result<(), Error> {
        if HostMap::read(addr.get(), out) {
            Ok(())
        } else {
            Err(Error::Unreadable {
                addr: addr.get(),
                size: out.len() as u64,
            })
        }
    }

    /// Store `data` at `addr`.
    ///
    /// The bytes are written at the host pointer, as `ST8` and the `memcpy` in
    /// `stack_move` do. A page this space has not committed read-write returns
    /// [`Error::NotWritable`] instead of faulting. Thaw a frozen region first.
    pub fn write(&mut self, addr: GuestAddr, data: &[u8]) -> Result<(), Error> {
        self.host
            .write(addr.get(), data)
            .map_err(|_| Error::NotWritable {
                addr: addr.get(),
                size: data.len() as u64,
            })
    }

    /// Make one [`FREEZE_SIZE`] region read-only until a write or [`Self::thaw`].
    ///
    /// `Ok(true)` means frozen or already frozen. `Ok(false)` means refused.
    pub fn freeze(&mut self, addr: GuestAddr) -> Result<bool, Error> {
        self.ready()?;
        let a = addr.get();
        if a & (FREEZE_SIZE - 1) != 0 || !self.watched(a, FREEZE_SIZE) {
            return Ok(false);
        }
        let region = a >> 21;
        if self.freeze.frozen.contains(&region) {
            return Ok(true);
        }
        if let Some(then) = self.freeze.thawed.get(&region) {
            if thaw_held(*then, Instant::now()) {
                return Ok(false);
            }
        }
        if !self.freeze_pages(region) {
            return Ok(false);
        }
        self.freeze.frozen.insert(region);
        self.freeze.freezes += 1;
        Ok(true)
    }

    /// Whether the [`FREEZE_SIZE`] region containing `addr` is frozen.
    pub fn frozen(&self, addr: GuestAddr) -> Result<bool, Error> {
        self.ready()?;
        let a = addr.get();
        Ok(a < ADDRESS_LIMIT && self.freeze.frozen.contains(&(a >> 21)))
    }

    /// Make frozen regions over `[addr, addr + size)` writable (`mem_thaw`).
    ///
    /// Also holds those regions thawed for five seconds, including when nothing
    /// there was frozen, so a file read still in flight can finish its store.
    pub fn thaw(&mut self, addr: GuestAddr, size: u64) -> Result<(), Error> {
        self.ready()?;
        self.thaw_range(addr.get(), size, Thaw::Mem)
    }

    /// First-write hook (`thaw_fault`). `Ok(true)` means the write should retry.
    pub fn write_fault(&mut self, addr: GuestAddr) -> Result<bool, Error> {
        self.ready()?;
        let a = addr.get();
        if a >= ADDRESS_LIMIT || !self.watched(a, 1) {
            return Ok(false);
        }
        let region = a >> 21;
        let was = self.freeze.frozen.contains(&region);
        self.thaw_region(region, Thaw::Fault)?;
        if was {
            return Ok(true);
        }
        let page = a & !(PAGE_SIZE - 1);
        let (state, _) = self.host.run(page, page + PAGE_SIZE);
        Ok(state == HostState::Committed(Protect::ReadWrite))
    }

    /// Regions frozen now, and freeze and thaw counts since the last call.
    pub fn freeze_stats(&mut self) -> Result<FreezeStats, Error> {
        self.ready()?;
        let stats = FreezeStats {
            frozen: self.freeze.frozen.len() as u64,
            freezes: std::mem::take(&mut self.freeze.freezes),
            fault_thaws: std::mem::take(&mut self.freeze.fault_thaws),
            other_thaws: std::mem::take(&mut self.freeze.mem_thaws)
                + std::mem::take(&mut self.freeze.map_thaws),
        };
        Ok(stats)
    }
}

impl Default for AddressSpace {
    fn default() -> Self {
        Self::unreserved()
    }
}

impl AddressSpace {
    fn try_reserve(
        &mut self,
        modules: &[Range],
        pool: Option<u64>,
        heap_extra: u64,
    ) -> Result<(), Error> {
        let (mods_lo, mods_hi) = module_window(modules)?;
        let pool = match pool {
            Some(0) => return Err(Error::Pool),
            Some(value) => value,
            None => DEFAULT_POOL.checked_add(heap_extra).ok_or(Error::Pool)?,
        };
        if pool == 0 {
            return Err(Error::Pool);
        }
        self.host
            .reserve(mods_lo, mods_hi - mods_lo, false)
            .map_err(|_| Error::RegionTaken("the module window"))?;
        self.host
            .reserve(KERNEL_BASE.get(), KERNEL_SIZE, false)
            .map_err(|_| Error::RegionTaken("the kernel region"))?;
        self.host
            .reserve(HOSTFN_BASE.get(), HOSTFN_SIZE, false)
            .map_err(|_| Error::RegionTaken("the host-function window"))?;
        let low = low_candidates(mods_lo)
            .into_iter()
            .find(|at| self.host.reserve(*at, LOW_SIZE, true).is_ok())
            .ok_or(Error::RegionTaken("the stack and heap block"))?;
        let alias = alias_candidates(low, mods_lo)
            .into_iter()
            .find(|at| self.host.reserve(*at, ALIAS_SIZE, true).is_ok())
            .ok_or(Error::RegionTaken("the alias region"))?;
        let pages = (ALIAS_SIZE / PAGE_SIZE) as usize;
        let mut alias_pages = Vec::new();
        alias_pages
            .try_reserve_exact(pages)
            .map_err(|_| Error::OutOfMemory)?;
        alias_pages.resize(pages, 0);
        self.layout = planned_layout(low, alias, pool);
        self.block_size = LOW_SIZE;
        self.mods_lo = mods_lo;
        self.mods_hi = mods_hi;
        self.alias_pages = alias_pages;
        self.phase = Phase::Reserved;
        Ok(())
    }

    fn ready(&self) -> Result<(), Error> {
        if self.phase == Phase::Reserved {
            Ok(())
        } else {
            Err(Error::Unreserved)
        }
    }

    fn image_bytes(&self) -> u64 {
        let mut total = 0u64;
        for module in &self.modules {
            total = total.saturating_add(module.image.size);
        }
        align_up(total, PAGE_SIZE).unwrap_or(u64::MAX)
    }

    fn watched(&self, addr: u64, size: u64) -> bool {
        let low = self.layout.aslr.base.get();
        let alias = self.layout.alias.base.get();
        contains(low, self.block_size, addr, size)
            || contains(alias, self.layout.alias.size, addr, size)
    }

    fn commit(&mut self, addr: u64, len: u64, what: &'static str) -> Result<(), Error> {
        self.thaw_range(addr, len, Thaw::Map)?;
        if len == 0 {
            return Ok(());
        }
        self.host.commit(addr, len).map_err(|_| Error::Host {
            what,
            addr,
            size: len,
        })
    }

    fn decommit(&mut self, addr: u64, len: u64, what: &'static str) -> Result<(), Error> {
        self.thaw_range(addr, len, Thaw::Map)?;
        if len == 0 {
            return Ok(());
        }
        self.host.decommit(addr, len).map_err(|_| Error::Host {
            what,
            addr,
            size: len,
        })
    }

    fn protect(
        &mut self,
        addr: u64,
        len: u64,
        protect: Protect,
        what: &'static str,
    ) -> Result<(), Error> {
        self.thaw_range(addr, len, Thaw::Map)?;
        if len == 0 {
            return Ok(());
        }
        self.host
            .protect(addr, len, protect)
            .map_err(|_| Error::Host {
                what,
                addr,
                size: len,
            })
    }

    fn stack_move(&mut self, unmap: bool, dst: u64, src: u64, n: u64) -> Result<SvcResult, Error> {
        self.ready()?;
        if n == 0 || (dst | src | n) & (PAGE_SIZE - 1) != 0 {
            return Ok(SvcResult::INVALID_ADDRESS);
        }
        if !contains(self.layout.stack.base.get(), self.layout.stack.size, dst, n) {
            return Ok(SvcResult::INVALID_REGION);
        }
        let in_heap = contains(self.layout.heap.base.get(), self.heap_size, src, n);
        let in_alias = contains(self.layout.alias.base.get(), self.layout.alias.size, src, n);
        if !in_heap && !in_alias {
            return Ok(SvcResult::INVALID_REGION);
        }
        if in_alias && !self.alias_all_mapped(src, n) {
            return Ok(SvcResult::INVALID_REGION);
        }
        let found = self
            .stack_maps
            .iter()
            .position(|map| map.dst == dst && map.src == src && map.size == n);
        if unmap {
            let Some(found) = found else {
                return Ok(SvcResult::INVALID_STATE);
            };
            self.protect(src, n, Protect::ReadWrite, "moved stack source")?;
            self.host.copy(src, dst, n).map_err(|_| Error::Host {
                what: "moved stack source",
                addr: src,
                size: n,
            })?;
            self.decommit(dst, n, "moved stack")?;
            self.stack_maps.swap_remove(found);
        } else {
            if self.stack_maps.len() == MAX_STACK_MAPS {
                return Ok(SvcResult::INVALID_STATE);
            }
            if self.stack_maps.iter().any(|map| {
                overlaps(dst, n, map.dst, map.size) || overlaps(src, n, map.src, map.size)
            }) {
                return Ok(SvcResult::INVALID_REGION);
            }
            self.commit(dst, n, "moved stack")?;
            self.host.copy(dst, src, n).map_err(|_| Error::Host {
                what: "moved stack",
                addr: dst,
                size: n,
            })?;
            self.protect(src, n, Protect::None, "moved stack source")?;
            self.stack_maps.push(StackMap { dst, src, size: n });
        }
        Ok(SvcResult::OK)
    }

    fn alias_all_mapped(&self, addr: u64, n: u64) -> bool {
        let first = (addr - self.layout.alias.base.get()) / PAGE_SIZE;
        let count = n / PAGE_SIZE;
        (0..count).all(|page| self.alias_pages[(first + page) as usize] != 0)
    }

    fn alias_map(&mut self, unmap: bool, addr: u64, n: u64) -> Result<SvcResult, Error> {
        self.ready()?;
        if n == 0 || (addr | n) & (PAGE_SIZE - 1) != 0 {
            return Ok(SvcResult::INVALID_ADDRESS);
        }
        if !contains(
            self.layout.alias.base.get(),
            self.layout.alias.size,
            addr,
            n,
        ) {
            return Ok(SvcResult::INVALID_REGION);
        }
        let first = (addr - self.layout.alias.base.get()) / PAGE_SIZE;
        let count = n / PAGE_SIZE;
        if unmap {
            if self
                .stack_maps
                .iter()
                .any(|map| overlaps(addr, n, map.src, map.size))
            {
                return Ok(SvcResult::INVALID_REGION);
            }
            let released = (0..count)
                .filter(|page| self.alias_pages[(first + page) as usize] != 0)
                .count() as u64;
            self.alias_runs(first, count, 1, false)?;
            let bytes = released.saturating_mul(PAGE_SIZE);
            self.alias_bytes = self.alias_bytes.checked_sub(bytes).ok_or(Error::Host {
                what: "physical memory",
                addr,
                size: n,
            })?;
        } else {
            let fresh = (0..count)
                .filter(|page| self.alias_pages[(first + page) as usize] == 0)
                .count() as u64;
            let used = fresh
                .saturating_mul(PAGE_SIZE)
                .saturating_add(self.alias_bytes)
                .saturating_add(self.heap_size)
                .saturating_add(self.image_bytes());
            if used > self.layout.pool {
                return Ok(SvcResult::LIMIT_REACHED);
            }
            self.alias_runs(first, count, 0, true)?;
            self.alias_bytes += fresh * PAGE_SIZE;
        }
        Ok(SvcResult::OK)
    }

    fn alias_runs(
        &mut self,
        first: u64,
        count: u64,
        want: u8,
        do_commit: bool,
    ) -> Result<(), Error> {
        let mut index = 0u64;
        while index < count {
            if self.alias_pages[(first + index) as usize] != want {
                index += 1;
                continue;
            }
            let mut end = index;
            while end < count && self.alias_pages[(first + end) as usize] == want {
                end += 1;
            }
            let addr = self.layout.alias.base.get() + (first + index) * PAGE_SIZE;
            let len = (end - index) * PAGE_SIZE;
            if do_commit {
                self.commit(addr, len, "physical memory")?;
            } else {
                self.decommit(addr, len, "physical memory")?;
            }
            let fill = u8::from(want == 0);
            for page in &mut self.alias_pages[(first + index) as usize..(first + end) as usize] {
                *page = fill;
            }
            index = end;
        }
        Ok(())
    }

    fn query_addr(&self, addr: u64) -> MemoryInfo {
        let low = self.layout.aslr.base.get();
        let info = if addr >= ADDRESS_LIMIT {
            memory_info(
                ADDRESS_LIMIT,
                0u64.wrapping_sub(ADDRESS_LIMIT),
                MemoryState::Inaccessible,
                Permission::None,
                MemoryAttr::NONE,
            )
        } else if addr < low {
            memory_info(
                0,
                low,
                MemoryState::Free,
                Permission::None,
                MemoryAttr::NONE,
            )
        } else if addr < low.wrapping_add(self.block_size) {
            self.query_block(addr, low)
        } else if addr.wrapping_sub(self.layout.alias.base.get()) < self.layout.alias.size {
            self.query_alias(addr)
        } else if let Some(index) = self.module_index(addr) {
            self.query_module(index, addr)
        } else if addr.wrapping_sub(self.layout.kernel.base.get()) < self.layout.kernel.size {
            memory_info(
                self.layout.kernel.base.get(),
                self.layout.kernel.size,
                MemoryState::ThreadLocal,
                Permission::ReadWrite,
                MemoryAttr::NONE,
            )
        } else if addr.wrapping_sub(self.layout.hostfn.base.get()) < self.layout.hostfn.size {
            memory_info(
                self.layout.hostfn.base.get(),
                self.layout.hostfn.size,
                MemoryState::Inaccessible,
                Permission::None,
                MemoryAttr::NONE,
            )
        } else {
            let (base, size) = self.taken_gap(addr);
            memory_info(
                base,
                size,
                MemoryState::Inaccessible,
                Permission::None,
                MemoryAttr::NONE,
            )
        };
        self.clip_stack_maps(addr, info)
    }

    fn query_block(&self, addr: u64, low: u64) -> MemoryInfo {
        let heap = self.layout.heap.base.get();
        let heap_end = heap.wrapping_add(self.heap_size);
        if addr >= heap && addr < heap_end {
            memory_info(
                heap,
                self.heap_size,
                MemoryState::Normal,
                Permission::ReadWrite,
                MemoryAttr::NONE,
            )
        } else if addr < heap {
            memory_info(
                low,
                heap.wrapping_sub(low),
                MemoryState::Free,
                Permission::None,
                MemoryAttr::NONE,
            )
        } else {
            let block_end = low.wrapping_add(self.block_size);
            memory_info(
                heap_end,
                block_end.wrapping_sub(heap_end),
                MemoryState::Free,
                Permission::None,
                MemoryAttr::NONE,
            )
        }
    }

    fn query_alias(&self, addr: u64) -> MemoryInfo {
        let base = self.layout.alias.base.get();
        let page = ((addr - base) / PAGE_SIZE) as usize;
        let value = self.alias_pages[page];
        let start = run_start(&self.alias_pages, page, value);
        let end = run_end(&self.alias_pages, page, value);
        if value == 0 {
            memory_info(
                base + start as u64 * PAGE_SIZE,
                (end - start) as u64 * PAGE_SIZE,
                MemoryState::Free,
                Permission::None,
                MemoryAttr::NONE,
            )
        } else {
            memory_info(
                base + start as u64 * PAGE_SIZE,
                (end - start) as u64 * PAGE_SIZE,
                MemoryState::Normal,
                Permission::ReadWrite,
                MemoryAttr::NONE,
            )
        }
    }

    fn query_module(&self, index: usize, addr: u64) -> MemoryInfo {
        let module = &self.modules[index];
        let base = module.image.base.get();
        let off = (addr - base) & !(PAGE_SIZE - 1);
        let perm = self.page_perm(index, off);
        let data = off >= module.image.data_off;
        let limit = if data { module.image.data_off } else { 0 };
        let end = if data {
            module.image.size
        } else {
            module.image.data_off
        };
        let mut lo = off;
        let mut hi = off + PAGE_SIZE;
        while lo > limit && self.page_perm(index, lo - PAGE_SIZE) == perm {
            lo -= PAGE_SIZE;
        }
        while hi < end && self.page_perm(index, hi) == perm {
            hi += PAGE_SIZE;
        }
        memory_info(
            base + lo,
            hi - lo,
            if data {
                MemoryState::CodeData
            } else {
                MemoryState::Code
            },
            perm_of(perm & 7),
            MemoryAttr::new(perm & MemoryAttr::PERMISSION_LOCKED.get()),
        )
    }

    fn clip_stack_maps(&self, addr: u64, mut info: MemoryInfo) -> MemoryInfo {
        for map in &self.stack_maps {
            let end = map.dst.wrapping_add(map.size);
            let src_end = map.src.wrapping_add(map.size);
            if addr >= map.dst && addr < end {
                return memory_info(
                    map.dst,
                    map.size,
                    MemoryState::Stack,
                    Permission::ReadWrite,
                    MemoryAttr::NONE,
                );
            }
            if addr >= map.src && addr < src_end {
                return memory_info(
                    map.src,
                    map.size,
                    MemoryState::Normal,
                    Permission::None,
                    MemoryAttr::STACK_SOURCE,
                );
            }
            let mut lo = info.base.get();
            let mut hi = info.base.get().wrapping_add(info.size);
            let edge = match info.state {
                MemoryState::Free => map.dst,
                MemoryState::Normal => map.src,
                _ => 0,
            };
            if edge == 0 {
                continue;
            }
            let edge_end = edge.wrapping_add(map.size);
            if edge_end <= addr && edge_end > lo {
                lo = edge_end;
            }
            if edge > addr && edge < hi {
                hi = edge;
            }
            info.base = GuestAddr::new(lo);
            info.size = hi.wrapping_sub(lo);
        }
        info
    }

    fn taken_gap(&self, addr: u64) -> (u64, u64) {
        let mut lo = 0u64;
        let mut hi = ADDRESS_LIMIT;
        let mut known = vec![
            (self.layout.aslr.base.get(), self.block_size),
            (self.layout.alias.base.get(), self.layout.alias.size),
            (self.layout.kernel.base.get(), self.layout.kernel.size),
            (self.layout.hostfn.base.get(), self.layout.hostfn.size),
        ];
        for module in &self.modules {
            known.push((module.image.base.get(), module.image.size));
        }
        for (base, size) in known {
            let end = base.wrapping_add(size);
            if end <= addr && end > lo {
                lo = end;
            }
            if base > addr && base < hi {
                hi = base;
            }
        }
        (lo, hi.wrapping_sub(lo))
    }

    fn module_index(&self, addr: u64) -> Option<usize> {
        self.modules
            .iter()
            .position(|module| addr.wrapping_sub(module.image.base.get()) < module.image.size)
    }

    fn module_data(&self, addr: u64, size: u64) -> Option<usize> {
        let index = self.module_index(addr)?;
        let module = &self.modules[index].image;
        let off = addr - module.base.get();
        if off >= module.data_off && size <= module.size - off {
            Some(index)
        } else {
            None
        }
    }

    fn perm_index(&self, index: usize, addr: u64) -> usize {
        let module = &self.modules[index].image;
        ((addr - module.base.get() - module.data_off) / PAGE_SIZE) as usize
    }

    fn perm_vec(&mut self, index: usize) -> &mut Vec<u8> {
        if self.modules[index].perm.is_none() {
            let module = &self.modules[index].image;
            let pages = ((module.size - module.data_off) / PAGE_SIZE) as usize;
            self.modules[index].perm = Some(vec![Permission::ReadWrite as u8; pages]);
        }
        match &mut self.modules[index].perm {
            Some(table) => table,
            None => unreachable!("permission table was just created"),
        }
    }

    fn page_perm(&self, index: usize, off: u64) -> u32 {
        let module = &self.modules[index];
        if off < module.image.data_off {
            let text_end =
                align_up(module.image.text_end, PAGE_SIZE).unwrap_or(module.image.data_off);
            return if off < text_end {
                Permission::ReadExecute as u32
            } else {
                Permission::Read as u32
            };
        }
        match &module.perm {
            Some(table) => u32::from(table[((off - module.image.data_off) / PAGE_SIZE) as usize]),
            None => Permission::ReadWrite as u32,
        }
    }

    fn collect_written(
        &mut self,
        addr: u64,
        size: u64,
        pages: &mut [GuestAddr],
        reset: bool,
    ) -> Result<u64, Error> {
        self.ready()?;
        if pages.is_empty() || size == 0 {
            return Ok(0);
        }
        if !self.watched(addr, size) {
            return Ok(u64::MAX);
        }
        let found = self
            .host
            .written(addr, size, pages.len(), reset)
            .ok_or(Error::Host {
                what: "written pages",
                addr,
                size,
            })?;
        for (slot, page) in pages.iter_mut().zip(&found) {
            *slot = GuestAddr::new(*page);
        }
        Ok(found.len() as u64)
    }

    fn freeze_pages(&mut self, region: u64) -> bool {
        let mut addr = region << 21;
        let end = addr + FREEZE_SIZE;
        let mut runs = Vec::new();
        while addr < end {
            let (state, next) = self.host.run(addr, end);
            if next <= addr {
                return false;
            }
            match state {
                HostState::Committed(Protect::ReadWrite) => {
                    if runs.len() == 16 {
                        return false;
                    }
                    runs.push((addr, next));
                }
                HostState::Reserved => {}
                HostState::Free | HostState::Committed(_) => return false,
            }
            addr = next;
        }
        if runs.is_empty() {
            return false;
        }
        for (index, &(start, stop)) in runs.iter().enumerate() {
            if self
                .host
                .protect(start, stop - start, Protect::Read)
                .is_err()
            {
                for &(start, stop) in runs.iter().take(index) {
                    let _ = self.host.protect(start, stop - start, Protect::ReadWrite);
                }
                return false;
            }
        }
        true
    }

    fn thaw_range(&mut self, addr: u64, len: u64, why: Thaw) -> Result<(), Error> {
        if len == 0 || addr >= ADDRESS_LIMIT {
            return Ok(());
        }
        let last = match addr.checked_add(len - 1) {
            Some(value) if value < ADDRESS_LIMIT => value,
            _ => ADDRESS_LIMIT - 1,
        };
        let first = addr >> 21;
        let final_region = last >> 21;
        for region in first..=final_region {
            self.thaw_region(region, why)?;
        }
        Ok(())
    }

    fn thaw_region(&mut self, region: u64, why: Thaw) -> Result<(), Error> {
        if why == Thaw::Mem {
            self.freeze.thawed.insert(region, Instant::now());
        }
        if !self.freeze.frozen.contains(&region) {
            return Ok(());
        }
        let mut addr = region << 21;
        let end = addr + FREEZE_SIZE;
        while addr < end {
            let (state, next) = self.host.run(addr, end);
            if next <= addr {
                return Err(Error::Host {
                    what: "thaw",
                    addr,
                    size: FREEZE_SIZE,
                });
            }
            if state == HostState::Committed(Protect::Read) {
                self.host
                    .protect(addr, next - addr, Protect::ReadWrite)
                    .map_err(|_| Error::Host {
                        what: "thaw",
                        addr,
                        size: next - addr,
                    })?;
            }
            addr = next;
        }
        self.freeze.frozen.remove(&region);
        match why {
            Thaw::Fault => self.freeze.fault_thaws += 1,
            Thaw::Mem => self.freeze.mem_thaws += 1,
            Thaw::Map => self.freeze.map_thaws += 1,
        }
        Ok(())
    }
}

fn planned_layout(low: u64, alias: u64, pool: u64) -> GuestLayout {
    GuestLayout {
        aslr: Range {
            base: GuestAddr::new(low),
            size: ADDRESS_LIMIT - low,
        },
        stack: Range {
            base: GuestAddr::new(low + STACK_OFF),
            size: STACK_SIZE,
        },
        heap: Range {
            base: GuestAddr::new(low + HEAP_OFF),
            size: HEAP_CAP,
        },
        alias: Range {
            base: GuestAddr::new(alias),
            size: ALIAS_SIZE,
        },
        kernel: Range {
            base: KERNEL_BASE,
            size: KERNEL_SIZE,
        },
        hostfn: Range {
            base: HOSTFN_BASE,
            size: HOSTFN_SIZE,
        },
        pool,
    }
}

fn module_window(modules: &[Range]) -> Result<(u64, u64), Error> {
    if modules.is_empty() {
        return Err(Error::Window);
    }
    let lo = modules[0].base.get();
    let last = &modules[modules.len() - 1];
    let last_end = last
        .base
        .get()
        .checked_add(last.size)
        .ok_or(Error::Window)?;
    let hi = align_up(last_end, WINDOW_ALIGN).ok_or(Error::Window)?;
    if lo % PAGE_SIZE != 0 || hi <= lo || hi > KERNEL_BASE.get() {
        return Err(Error::Window);
    }
    for module in modules {
        let base = module.base.get();
        let end = base.checked_add(module.size).ok_or(Error::Window)?;
        if base < lo || end > hi {
            return Err(Error::Window);
        }
    }
    Ok((lo, hi))
}

fn low_candidates(mods_lo: u64) -> Vec<u64> {
    let mut at = LOW_SEARCH_FROM;
    let mut found = Vec::new();
    loop {
        let Some(end) = at.checked_add(LOW_SIZE) else {
            break;
        };
        if end > mods_lo {
            break;
        }
        found.push(at);
        let Some(next) = at.checked_add(GIB) else {
            break;
        };
        at = next;
    }
    found
}

fn alias_candidates(low: u64, mods_lo: u64) -> Vec<u64> {
    let Some(start) = low.checked_add(LOW_SIZE) else {
        return Vec::new();
    };
    let Some(mut at) = align_up(start, ALIAS_ALIGN) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    loop {
        let Some(end) = at.checked_add(ALIAS_SIZE) else {
            break;
        };
        if end > mods_lo {
            break;
        }
        found.push(at);
        let Some(next) = at.checked_add(ALIAS_ALIGN) else {
            break;
        };
        at = next;
    }
    found
}

fn align_up(value: u64, align: u64) -> Option<u64> {
    value.checked_add(align - 1).map(|sum| sum & !(align - 1))
}

fn contains(base: u64, len: u64, addr: u64, size: u64) -> bool {
    addr >= base && size <= len && addr - base <= len - size
}

fn overlaps(a: u64, n: u64, b: u64, m: u64) -> bool {
    a < b.wrapping_add(m) && b < a.wrapping_add(n)
}

fn memory_info(
    base: u64,
    size: u64,
    state: MemoryState,
    perm: Permission,
    attr: MemoryAttr,
) -> MemoryInfo {
    MemoryInfo {
        base: GuestAddr::new(base),
        size,
        state,
        attr,
        perm,
        ipc: 0,
        device: 0,
    }
}

fn perm_of(raw: u32) -> Permission {
    match raw {
        1 => Permission::Read,
        3 => Permission::ReadWrite,
        5 => Permission::ReadExecute,
        _ => Permission::None,
    }
}

fn kclass(size: u64) -> Option<usize> {
    let mut shift = KMIN_SHIFT;
    while shift < 63 && (1u64 << shift) < size {
        shift += 1;
    }
    let class = (shift - KMIN_SHIFT) as usize;
    if class < KCLASSES {
        Some(class)
    } else {
        None
    }
}

fn run_start(pages: &[u8], index: usize, value: u8) -> usize {
    let mut cursor = index;
    while cursor > 0 && pages[cursor - 1] == value {
        cursor -= 1;
    }
    cursor
}

fn run_end(pages: &[u8], index: usize, value: u8) -> usize {
    let mut cursor = index;
    while cursor < pages.len() && pages[cursor] == value {
        cursor += 1;
    }
    cursor
}

fn thaw_held(then: Instant, now: Instant) -> bool {
    match now.checked_duration_since(then) {
        Some(elapsed) => elapsed < HOLD,
        None => true,
    }
}

const _: () = {
    assert!(STACK_OFF + STACK_SIZE <= HEAP_OFF);
    assert!(HEAP_OFF + HEAP_CAP <= LOW_SIZE);
    assert!(HEAP_QUANTUM == FREEZE_SIZE);
};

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
#[path = "tests.rs"]
mod tests;
