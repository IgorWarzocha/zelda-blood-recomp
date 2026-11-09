use super::{ALIAS_PAGE_BOOK, STACK_MAP_BOOK, SYSTEM_RESOURCE_BUDGET};
use crate::{
    ADDRESS_LIMIT, Error, GuestAddr, MemoryAttr, MemoryInfo, MemoryState, PAGE_SIZE, Permission,
    info_id,
};

impl super::AddressSpace {
    /// QueryMemory (0x06).
    pub fn query(&self, addr: GuestAddr) -> Result<MemoryInfo, Error> {
        self.ready()?;
        Ok(self.query_addr(addr.get()))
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
}

pub(super) fn memory_info(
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
