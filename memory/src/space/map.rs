use super::place::{contains, overlaps};
use super::query::memory_info;
use super::{StackMap, MAX_STACK_MAPS};
use crate::host::Protect;
use crate::{
    Error, GuestAddr, MemoryAttr, MemoryInfo, MemoryState, Permission, SvcResult, PAGE_SIZE,
};

impl super::AddressSpace {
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

    /// MapPhysicalMemory (0x2C). Maps only the still-unmapped pages of the alias range.
    pub fn map_physical(&mut self, addr: GuestAddr, size: u64) -> Result<SvcResult, Error> {
        self.alias_map(false, addr.get(), size)
    }

    /// UnmapPhysicalMemory (0x2D).
    pub fn unmap_physical(&mut self, addr: GuestAddr, size: u64) -> Result<SvcResult, Error> {
        self.alias_map(true, addr.get(), size)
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
        let hide_src = in_heap || in_alias;
        if !hide_src && (unmap || !self.readable(src, n)?) {
            return self.outside_source(src, n);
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
            if hide_src {
                self.protect(src, n, Protect::None, "moved stack source")?;
            }
            self.stack_maps.push(StackMap { dst, src, size: n });
        }
        Ok(SvcResult::OK)
    }

    fn readable(&self, src: u64, n: u64) -> Result<bool, Error> {
        let end = src.wrapping_add(n);
        let mut at = src;
        while at < end {
            let info = self.query(GuestAddr::new(at))?;
            if !matches!(
                info.perm,
                Permission::Read | Permission::ReadWrite | Permission::ReadExecute
            ) {
                return Ok(false);
            }
            let next = info.base.get().wrapping_add(info.size);
            if next <= at {
                return Ok(false);
            }
            at = next;
        }
        Ok(true)
    }

    /// A source outside the heap and alias is `InvalidMemoryRegion` when nothing
    /// is committed there. Mapped code or data has the wrong state, which is
    /// `InvalidCurrentMemory`.
    fn outside_source(&self, src: u64, n: u64) -> Result<SvcResult, Error> {
        let end = src.wrapping_add(n);
        let mut at = src;
        while at < end {
            let info = self.query(GuestAddr::new(at))?;
            match info.state {
                MemoryState::Free | MemoryState::Inaccessible => {}
                _ => return Ok(SvcResult::INVALID_STATE),
            }
            let next = info.base.get().wrapping_add(info.size);
            if next <= at {
                break;
            }
            at = next;
        }
        Ok(SvcResult::INVALID_REGION)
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

    /// Moved stacks: the destination is Stack, the source is Normal without
    /// access, and free or normal regions around them are clipped (`mem_query`).
    pub(super) fn clip_stack_maps(&self, addr: u64, mut info: MemoryInfo) -> MemoryInfo {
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
}
