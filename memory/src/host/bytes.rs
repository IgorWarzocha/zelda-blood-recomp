use super::Fail;
use crate::PAGE_SIZE;
use std::sync::atomic::{AtomicU32, Ordering};

impl super::HostMap {
    /// Store `data` at `addr` when every touched page is committed read-write.
    ///
    /// Unresolvable guest PTEs return failure rather than waiting on the GPU
    /// broker under the map lock. Kernel I/O failure can leave a written prefix.
    pub fn write(&mut self, addr: u64, data: &[u8]) -> Result<(), Fail> {
        if data.is_empty() {
            return Ok(());
        }
        let len = data.len() as u64;
        if let Some(end) = addr.checked_add(len)
            && let Some((index, slot)) = self.locate(addr)
        {
            let mapping = &self.maps[index];
            if end <= mapping.addr + mapping.len {
                let first_page = addr & !(PAGE_SIZE - 1);
                let last_page = (end - 1) & !(PAGE_SIZE - 1);
                let count = ((last_page - first_page) / PAGE_SIZE) as usize + 1;
                if !mapping.state.allow(slot, count, true) {
                    return Err(Fail { addr, size: len });
                }
                if !mapping.native && !mapping.watch {
                    return self.store_cpu(addr, data);
                }
                if mapping.native && self.guarded(addr, len) {
                    return Err(Fail { addr, size: len });
                }
                self.mark_cpu_dirty(addr, len);
                return self.store_cpu(addr, data);
            }
        }
        if !self.is_writable(addr, len) {
            return Err(Fail { addr, size: len });
        }
        if self.guarded(addr, len) {
            return Err(Fail { addr, size: len });
        }
        self.mark_cpu_dirty(addr, len);
        self.store_cpu(addr, data)
    }

    /// Publish sorted, disjoint byte runs without charging each small run as
    /// another write to the same watched page. Validate every run before stores.
    pub fn write_ranges(
        &mut self,
        addr: u64,
        data: &[u8],
        ranges: &[std::ops::Range<usize>],
    ) -> Result<(), Fail> {
        self.write_ranges_impl(addr, data, ranges, false)
    }

    pub(super) fn write_ranges_impl(
        &mut self,
        addr: u64,
        data: &[u8],
        ranges: &[std::ops::Range<usize>],
        canonical: bool,
    ) -> Result<(), Fail> {
        // A canonical publication retains one contiguous backing. Resolve it
        // once before validating any individual masked store.
        let canonical_address = if canonical {
            Some(self.canonical_address(addr, data.len() as u64)?)
        } else {
            None
        };
        let failure = || Fail {
            addr,
            size: data.len() as u64,
        };
        let mut previous_end = 0;
        let mut pages: Vec<(u64, u64)> = Vec::new();
        for range in ranges {
            if range.start < previous_end || range.start >= range.end || range.end > data.len() {
                return Err(failure());
            }
            let start = addr.checked_add(range.start as u64).ok_or_else(failure)?;
            let last = addr
                .checked_add((range.end - 1) as u64)
                .ok_or_else(failure)?;
            let lo = start & !(PAGE_SIZE - 1);
            let hi = (last & !(PAGE_SIZE - 1))
                .checked_add(PAGE_SIZE)
                .ok_or_else(failure)?;
            if let Some(previous) = pages.last_mut().filter(|(_, end)| lo <= *end) {
                previous.1 = previous.1.max(hi);
            } else {
                pages.push((lo, hi));
            }
            previous_end = range.end;
        }
        // Permissions, like write tracking, are page-granular. Thousands of
        // tiny texel/byte runs on one page need one lookup, not thousands.
        // Complete validation still precedes every store.
        for &(lo, hi) in &pages {
            if !self.is_writable(lo, hi - lo) || (!canonical && self.guarded(lo, hi - lo)) {
                return Err(failure());
            }
        }
        // Account every potentially partial kernel store before issuing it.
        if canonical {
            // Preservation is already page-granular. Save each touched page
            // before any mutation instead of locking history for every texel.
            for &(lo, hi) in &pages {
                self.preserve_cpu_generations(lo, hi - lo)?;
            }
            self.mark_canonical_ranges(addr, ranges, &pages);
        } else {
            for &(lo, hi) in &pages {
                self.mark_cpu_dirty(lo, hi - lo);
            }
        }
        for range in ranges {
            // SAFETY: all destinations were checked while the caller owns the
            // address-space guard; only the requested bytes are overwritten.
            if let Some(base) = canonical_address {
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        data.as_ptr().add(range.start),
                        (base + range.start as u64) as *mut u8,
                        range.len(),
                    );
                }
            } else {
                self.store_cpu(addr + range.start as u64, &data[range.clone()])?;
            }
        }
        Ok(())
    }

    /// `memcpy` from `src` to `dst`. Both ranges must already be mapped.
    ///
    /// `dst` is committed read-write. `src` is readable. The ranges do not overlap:
    /// stack destinations and heap or alias sources are different regions.
    pub fn copy(&mut self, dst: u64, src: u64, len: u64) -> Result<(), Fail> {
        if len != 0 && overlaps(dst, len, src, len) {
            return Err(Fail {
                addr: dst,
                size: len,
            });
        }
        self.move_bytes(dst, src, len)
    }

    /// Checked guest `memmove`, including overlapping ranges.
    pub fn move_bytes(&mut self, dst: u64, src: u64, len: u64) -> Result<(), Fail> {
        if len == 0 {
            return Ok(());
        }
        if !self.is_writable(dst, len) || !self.is_readable(src, len) {
            return Err(Fail {
                addr: dst,
                size: len,
            });
        }
        if self.guarded(dst, len) || self.guarded(src, len) {
            return Err(Fail {
                addr: dst,
                size: len,
            });
        }
        self.mark_cpu_dirty(dst, len);
        // This locked mapping-operation path cannot wait on guest PTE faults.
        // Stage bounded chunks in memmove order; imported libc copies instead
        // retain mapping pins and run directly outside this mutex.
        let mut bytes = vec![0; len.min(64 * 1024) as usize];
        let backward = dst > src && dst - src < len;
        let mut remaining = len;
        while remaining != 0 {
            let count = remaining.min(bytes.len() as u64);
            let offset = if backward {
                remaining - count
            } else {
                len - remaining
            };
            let part = &mut bytes[..count as usize];
            Self::read_cpu(self.cpu_guard().as_ref(), src + offset, part).map_err(|_| Fail {
                addr: src + offset,
                size: count,
            })?;
            self.store_cpu(dst + offset, part)?;
            remaining -= count;
        }
        Ok(())
    }

    pub fn zero(&mut self, addr: u64, len: u64) -> Result<(), Fail> {
        if len == 0 {
            return Ok(());
        }
        if !self.is_writable(addr, len) {
            return Err(Fail { addr, size: len });
        }
        if self.guarded(addr, len) {
            return Err(Fail { addr, size: len });
        }
        self.mark_cpu_dirty(addr, len);
        let zeros = [0; 64 * 1024];
        let mut offset = 0;
        while offset < len {
            let count = (len - offset).min(zeros.len() as u64);
            self.store_cpu(addr + offset, &zeros[..count as usize])?;
            offset += count;
        }
        Ok(())
    }

    /// Page addresses inside `[addr, addr + len)` with the dirty bit set.
    ///
    /// `None` when that span is not one watched reservation. A page past `max`
    /// stays dirty.
    pub fn written(
        &mut self,
        addr: u64,
        len: u64,
        max: usize,
        reset: bool,
    ) -> Result<Option<Vec<u64>>, Fail> {
        if len == 0 {
            return Ok(Some(Vec::new()));
        }
        let end = addr.checked_add(len).ok_or(Fail { addr, size: len })?;
        let Some((index, _)) = self.locate(addr) else {
            return Ok(None);
        };
        let mapping = &self.maps[index];
        if !mapping.watch || !mapping.native || end > mapping.addr + mapping.len {
            return Ok(None);
        }
        let base = self.maps[index].addr;
        let first = ((addr - base) / PAGE_SIZE) as usize;
        let last = ((end - 1 - base) / PAGE_SIZE) as usize;
        self.mark_watched_pages(
            index,
            base + first as u64 * PAGE_SIZE,
            base + (last + 1) as u64 * PAGE_SIZE,
        );
        self.harvest(
            index,
            base + first as u64 * PAGE_SIZE,
            (last - first + 1) as u64 * PAGE_SIZE,
        )?;
        let mut pages = Vec::new();
        let mapping = &mut self.maps[index];
        'words: for word in first / 64..=last / 64 {
            let lo = if word == first / 64 { first % 64 } else { 0 };
            let hi = if word == last / 64 { last % 64 + 1 } else { 64 };
            let mut bits = mapping.dirty[word] & (u64::MAX << lo) & (u64::MAX >> (64 - hi));
            while bits != 0 {
                if pages.len() == max {
                    break 'words;
                }
                let bit = bits.trailing_zeros() as usize;
                pages.push(base + (word * 64 + bit) as u64 * PAGE_SIZE);
                if reset {
                    mapping.dirty[word] &= !(1u64 << bit);
                }
                bits &= bits - 1;
            }
        }
        Ok(Some(pages))
    }

    pub(crate) fn is_writable(&self, addr: u64, len: u64) -> bool {
        self.pages_are(addr, len, true)
    }

    pub(crate) fn is_readable(&self, addr: u64, len: u64) -> bool {
        self.pages_are(addr, len, false)
    }

    fn pages_are(&self, addr: u64, len: u64, write: bool) -> bool {
        if len == 0 {
            return true;
        }
        let Some(last) = addr.checked_add(len - 1) else {
            return false;
        };
        let mut page = addr & !(PAGE_SIZE - 1);
        let end_page = last & !(PAGE_SIZE - 1);
        loop {
            let Some((index, slot)) = self.locate(page) else {
                return false;
            };
            let mapping = &self.maps[index];
            let mapping_end = mapping.addr + mapping.len;
            let last = end_page.min(mapping_end - PAGE_SIZE);
            let count = ((last - page) / PAGE_SIZE) as usize + 1;
            if !mapping.state.allow(slot, count, write) {
                return false;
            }
            if last == end_page {
                return true;
            }
            page = mapping_end;
        }
    }

    pub(crate) fn mark_dirty(&mut self, addr: u64, len: u64) {
        if len == 0 {
            return;
        }
        let Some(end) = addr.checked_add(len) else {
            return;
        };
        let selected = self.overlapping_maps(addr, end);
        for mapping in &mut self.maps[selected] {
            let lo = addr.max(mapping.addr);
            let hi = end.min(mapping.addr + mapping.len);
            if lo < hi {
                let first = ((lo - mapping.addr) / PAGE_SIZE) as usize;
                let last = (hi - mapping.addr).div_ceil(PAGE_SIZE) as usize;
                mapping.set_dirty(first, last - first, true);
            }
        }
    }
}

fn overlaps(a: u64, n: u64, b: u64, m: u64) -> bool {
    a < b.wrapping_add(m) && b < a.wrapping_add(n)
}

#[inline]
pub unsafe fn load_u8(addr: u64) -> u8 {
    unsafe { std::ptr::read_unaligned(addr as *const u8) }
}
#[inline]
pub unsafe fn load_u16(addr: u64) -> u16 {
    unsafe { std::ptr::read_unaligned(addr as *const u16) }
}
#[inline]
pub unsafe fn load_u32(addr: u64) -> u32 {
    unsafe { std::ptr::read_unaligned(addr as *const u32) }
}
#[inline]
pub unsafe fn load_u64(addr: u64) -> u64 {
    unsafe { std::ptr::read_unaligned(addr as *const u64) }
}
#[inline]
pub unsafe fn store_u8(addr: u64, value: u8) {
    unsafe {
        std::ptr::write_unaligned(addr as *mut u8, value);
    }
}
#[inline]
pub unsafe fn store_u16(addr: u64, value: u16) {
    unsafe {
        std::ptr::write_unaligned(addr as *mut u16, value);
    }
}
#[inline]
pub unsafe fn store_u32(addr: u64, value: u32) {
    unsafe {
        std::ptr::write_unaligned(addr as *mut u32, value);
    }
}
#[inline]
pub unsafe fn store_u64(addr: u64, value: u64) {
    unsafe {
        std::ptr::write_unaligned(addr as *mut u64, value);
    }
}

// These operations share hardware atomicity with generated C guest atomics.
// The map lock prevents a new GPU arm after guarded-range rejection. Actual
// unowned minor/WP faults use the independent dispatcher, which never needs
// this map or the caller's kernel lock. Do not CONTINUE speculative PTEs here.
impl super::HostMap {
    pub fn atomic_load_u32(&self, addr: u64) -> Result<u32, Fail> {
        if addr & 3 != 0 || !self.is_readable(addr, 4) || self.guarded(addr, 4) {
            return Err(Fail { addr, size: 4 });
        }
        // SAFETY: owned committed pages cover an aligned u32. The caller's map
        // guard prevents unmapping while this short-lived atomic view is used.
        Ok(unsafe { AtomicU32::from_ptr(addr as *mut u32) }.load(Ordering::SeqCst))
    }

    pub fn atomic_store_u32(&mut self, addr: u64, value: u32) -> Result<(), Fail> {
        if addr & 3 != 0 || !self.is_writable(addr, 4) || self.guarded(addr, 4) {
            return Err(Fail { addr, size: 4 });
        }
        // SAFETY: checked alignment, ownership and write permission above.
        unsafe { AtomicU32::from_ptr(addr as *mut u32) }.store(value, Ordering::SeqCst);
        self.mark_cpu_dirty(addr, 4);
        Ok(())
    }

    pub fn atomic_add_u32(&mut self, addr: u64, value: u32) -> Result<u32, Fail> {
        if addr & 3 != 0 || !self.is_writable(addr, 4) || self.guarded(addr, 4) {
            return Err(Fail { addr, size: 4 });
        }
        // SAFETY: checked alignment, ownership and write permission above.
        let previous =
            unsafe { AtomicU32::from_ptr(addr as *mut u32) }.fetch_add(value, Ordering::SeqCst);
        self.mark_cpu_dirty(addr, 4);
        Ok(previous)
    }

    pub fn compare_exchange_u32(
        &mut self,
        addr: u64,
        expected: &mut u32,
        value: u32,
    ) -> Result<bool, Fail> {
        if addr & 3 != 0 || !self.is_writable(addr, 4) || self.guarded(addr, 4) {
            return Err(Fail { addr, size: 4 });
        }
        // SAFETY: checked alignment, ownership and write permission above.
        match unsafe { AtomicU32::from_ptr(addr as *mut u32) }.compare_exchange(
            *expected,
            value,
            Ordering::SeqCst,
            Ordering::SeqCst,
        ) {
            Ok(_) => {
                self.mark_cpu_dirty(addr, 4);
                Ok(true)
            }
            Err(actual) => {
                *expected = actual;
                Ok(false)
            }
        }
    }
}
