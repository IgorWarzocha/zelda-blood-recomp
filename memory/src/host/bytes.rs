use std::ffi::c_void;
use std::os::raw::c_int;

use super::{Fail, IoVec, ST_READ, ST_RW, process_vm_readv};
use crate::PAGE_SIZE;

impl super::HostMap {
    /// `plat_mem_read`: copy `out.len()` bytes, or fail without faulting.
    pub fn read(addr: u64, out: &mut [u8]) -> bool {
        if out.is_empty() {
            return true;
        }
        let local = IoVec {
            iov_base: out.as_mut_ptr().cast(),
            iov_len: out.len(),
        };
        let remote = IoVec {
            iov_base: addr as *mut c_void,
            iov_len: out.len(),
        };
        let copied =
            unsafe { process_vm_readv(std::process::id() as c_int, &local, 1, &remote, 1, 0) };
        copied == out.len() as isize
    }

    /// Store `data` at `addr` when every touched page is committed read-write.
    ///
    /// The copy is the host store used by `ST*` and by `memcpy` in `mem_map`.
    /// A range that would fault returns [`Fail`] and is left untouched.
    pub fn write(&mut self, addr: u64, data: &[u8]) -> Result<(), Fail> {
        if data.is_empty() {
            return Ok(());
        }
        let len = data.len() as u64;
        if !self.is_writable(addr, len) {
            return Err(Fail { addr, size: len });
        }
        unsafe {
            std::ptr::copy_nonoverlapping(data.as_ptr(), addr as *mut u8, data.len());
        }
        self.mark_dirty(addr, len);
        Ok(())
    }

    /// `memcpy` from `src` to `dst`. Both ranges must already be mapped.
    ///
    /// `dst` is committed read-write. `src` is readable. The ranges do not overlap:
    /// stack destinations and heap or alias sources are different regions.
    pub fn copy(&mut self, dst: u64, src: u64, len: u64) -> Result<(), Fail> {
        if len == 0 {
            return Ok(());
        }
        if overlaps(dst, len, src, len)
            || !self.is_writable(dst, len)
            || !self.is_readable(src, len)
        {
            return Err(Fail {
                addr: dst,
                size: len,
            });
        }
        unsafe {
            std::ptr::copy_nonoverlapping(src as *const u8, dst as *mut u8, len as usize);
        }
        self.mark_dirty(dst, len);
        Ok(())
    }

    pub fn zero(&mut self, addr: u64, len: u64) -> Result<(), Fail> {
        if len == 0 {
            return Ok(());
        }
        if !self.is_writable(addr, len) {
            return Err(Fail { addr, size: len });
        }
        unsafe {
            std::ptr::write_bytes(addr as *mut u8, 0, len as usize);
        }
        self.mark_dirty(addr, len);
        Ok(())
    }

    /// Page addresses inside `[addr, addr + len)` with the dirty bit set.
    ///
    /// `None` when that span is not one watched reservation. A page past `max`
    /// stays dirty.
    pub fn written(&mut self, addr: u64, len: u64, max: usize, reset: bool) -> Option<Vec<u64>> {
        if len == 0 {
            return Some(Vec::new());
        }
        let end = addr.checked_add(len)?;
        let index = self.maps.iter().position(|mapping| {
            mapping.watch && addr >= mapping.addr && end <= mapping.addr + mapping.len
        })?;
        let base = self.maps[index].addr;
        let first = ((addr - base) / PAGE_SIZE) as usize;
        let last = ((end - 1 - base) / PAGE_SIZE) as usize;
        let mut pages = Vec::new();
        for page in first..=last {
            let dirty = {
                let mapping = &self.maps[index];
                let bit = 1u64 << (page % 64);
                mapping.dirty[page / 64] & bit != 0
            };
            if !dirty {
                continue;
            }
            if pages.len() == max {
                break;
            }
            pages.push(base + page as u64 * PAGE_SIZE);
            if reset {
                let mapping = &mut self.maps[index];
                mapping.dirty[page / 64] &= !(1u64 << (page % 64));
            }
        }
        Some(pages)
    }

    pub(crate) fn is_writable(&self, addr: u64, len: u64) -> bool {
        self.pages_are(addr, len, true)
    }

    pub(crate) fn is_readable(&self, addr: u64, len: u64) -> bool {
        self.pages_are(addr, len, false)
    }

    fn pages_are(&self, addr: u64, len: u64, write: bool) -> bool {
        let Some(last) = addr.checked_add(len - 1) else {
            return false;
        };
        let mut page = addr & !(PAGE_SIZE - 1);
        let end_page = last & !(PAGE_SIZE - 1);
        loop {
            let Some((index, slot)) = self.locate(page) else {
                return false;
            };
            let state = self.maps[index].state[slot];
            let ok = if write {
                state == ST_RW
            } else {
                state == ST_READ || state == ST_RW
            };
            if !ok {
                return false;
            }
            if page == end_page {
                return true;
            }
            page += PAGE_SIZE;
        }
    }

    fn mark_dirty(&mut self, addr: u64, len: u64) {
        let Some(last) = addr.checked_add(len - 1) else {
            return;
        };
        let mut page = addr & !(PAGE_SIZE - 1);
        let end_page = last & !(PAGE_SIZE - 1);
        loop {
            if let Some((index, slot)) = self.locate(page) {
                let mapping = &mut self.maps[index];
                if mapping.watch {
                    mapping.dirty[slot / 64] |= 1u64 << (slot % 64);
                }
            }
            if page == end_page {
                break;
            }
            page += PAGE_SIZE;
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
