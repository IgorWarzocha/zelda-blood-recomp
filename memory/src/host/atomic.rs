//! These operations share hardware atomicity with generated C guest atomics.

use super::{Fail, HostMap};
use std::sync::atomic::{AtomicU32, Ordering};

impl HostMap {
    pub fn atomic_load_u32(&self, addr: u64) -> Result<u32, Fail> {
        if addr & 3 != 0 || !self.is_readable(addr, 4) || self.guarded(addr, 4) {
            return Err(Fail { addr, size: 4 });
        }
        self.prepare_atomic(addr, false)?;
        // SAFETY: owned committed pages cover an aligned u32. The caller's map
        // guard prevents unmapping while this short-lived atomic view is used.
        Ok(unsafe { AtomicU32::from_ptr(addr as *mut u32) }.load(Ordering::SeqCst))
    }

    pub fn atomic_store_u32(&mut self, addr: u64, value: u32) -> Result<(), Fail> {
        if addr & 3 != 0 || !self.is_writable(addr, 4) || self.guarded(addr, 4) {
            return Err(Fail { addr, size: 4 });
        }
        self.prepare_atomic(addr, true)?;
        // SAFETY: checked alignment, ownership and write permission above.
        unsafe { AtomicU32::from_ptr(addr as *mut u32) }.store(value, Ordering::SeqCst);
        self.mark_cpu_dirty(addr, 4);
        Ok(())
    }

    pub fn atomic_add_u32(&mut self, addr: u64, value: u32) -> Result<u32, Fail> {
        if addr & 3 != 0 || !self.is_writable(addr, 4) || self.guarded(addr, 4) {
            return Err(Fail { addr, size: 4 });
        }
        self.prepare_atomic(addr, true)?;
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
        self.prepare_atomic(addr, true)?;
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

    fn prepare_atomic(&self, addr: u64, write: bool) -> Result<(), Fail> {
        if let Some(guard) = self.cpu_guard() {
            let result = if write {
                guard.prepare_cpu_write(addr, 4)
            } else {
                guard.prepare_cpu_read(addr, 4)
            };
            result.map_err(|_| Fail { addr, size: 4 })?;
        }
        Ok(())
    }
}
