use super::Fail;
use crate::PAGE_SIZE;
use std::sync::atomic::{AtomicU32, Ordering};

impl super::HostMap {
    /// Store `data` at `addr` when every touched page is committed read-write.
    pub fn write(&mut self, addr: u64, data: &[u8]) -> Result<(), Fail> {
        if data.is_empty() {
            return Ok(());
        }
        let len = data.len() as u64;
        if !self.is_writable(addr, len) {
            return Err(Fail { addr, size: len });
        }
        self.store_cpu(addr, data)
    }

    /// Publish sorted, disjoint byte runs after validating every run.
    pub fn write_ranges(
        &mut self,
        addr: u64,
        data: &[u8],
        ranges: &[std::ops::Range<usize>],
    ) -> Result<(), Fail> {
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
        for &(lo, hi) in &pages {
            if !self.is_writable(lo, hi - lo) {
                return Err(failure());
            }
        }
        for range in ranges {
            self.store_cpu(addr + range.start as u64, &data[range.clone()])?;
        }
        Ok(())
    }

    /// `memcpy` from `src` to `dst`. Both ranges must already be mapped and non-overlapping.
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
            Self::read_cpu(src + offset, part).map_err(|_| Fail {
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
        let zeros = [0; 64 * 1024];
        let mut offset = 0;
        while offset < len {
            let count = (len - offset).min(zeros.len() as u64);
            self.store_cpu(addr + offset, &zeros[..count as usize])?;
            offset += count;
        }
        Ok(())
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

impl super::HostMap {
    pub fn atomic_load_u32(&self, addr: u64) -> Result<u32, Fail> {
        if addr & 3 != 0 || !self.is_readable(addr, 4) {
            return Err(Fail { addr, size: 4 });
        }
        Ok(unsafe { AtomicU32::from_ptr(addr as *mut u32) }.load(Ordering::SeqCst))
    }

    pub fn atomic_store_u32(&mut self, addr: u64, value: u32) -> Result<(), Fail> {
        if addr & 3 != 0 || !self.is_writable(addr, 4) {
            return Err(Fail { addr, size: 4 });
        }
        unsafe { AtomicU32::from_ptr(addr as *mut u32) }.store(value, Ordering::SeqCst);
        Ok(())
    }

    pub fn atomic_add_u32(&mut self, addr: u64, value: u32) -> Result<u32, Fail> {
        if addr & 3 != 0 || !self.is_writable(addr, 4) {
            return Err(Fail { addr, size: 4 });
        }
        Ok(unsafe { AtomicU32::from_ptr(addr as *mut u32) }.fetch_add(value, Ordering::SeqCst))
    }

    pub fn compare_exchange_u32(
        &mut self,
        addr: u64,
        expected: &mut u32,
        value: u32,
    ) -> Result<bool, Fail> {
        if addr & 3 != 0 || !self.is_writable(addr, 4) {
            return Err(Fail { addr, size: 4 });
        }
        match unsafe { AtomicU32::from_ptr(addr as *mut u32) }.compare_exchange(
            *expected,
            value,
            Ordering::SeqCst,
            Ordering::SeqCst,
        ) {
            Ok(_) => Ok(true),
            Err(actual) => {
                *expected = actual;
                Ok(false)
            }
        }
    }
}
