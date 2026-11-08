//! Loads and stores in the kernel window.
//!
//! The thread-local region lives in the kernel word map at `KERNEL_BASE`.
//! The address space reserves that window and does not commit its pages.

use kernel::Kernel;
use memory::{KERNEL_BASE, KERNEL_SIZE};

use crate::active;

pub(crate) fn in_kernel(addr: u64) -> bool {
    let base = KERNEL_BASE.get();
    addr >= base && addr < base.saturating_add(KERNEL_SIZE)
}

pub(crate) fn read(addr: u64, width: u32) -> Option<u64> {
    let kernel = kernel()?;
    // SAFETY: `kernel` is the live boot kernel. The borrow ends with this call.
    let kernel = unsafe { &*kernel };
    Some(match width {
        1 => u64::from(kernel.read_u32(addr) as u8),
        2 => u64::from(kernel.read_u32(addr) as u16),
        4 => u64::from(kernel.read_u32(addr)),
        8 => kernel.read_u64(addr),
        _ => return None,
    })
}

/// 32-bit compare-and-swap. Returns the word observed before the store.
pub(crate) fn compare_exchange_u32(addr: u64, expected: u32, desired: u32) -> Option<u32> {
    if in_kernel(addr) {
        let kernel = kernel()?;
        // SAFETY: `kernel` is the live boot kernel. The borrow ends with this call.
        let kernel = unsafe { &mut *kernel };
        let current = kernel.read_u32(addr);
        if current == expected {
            kernel.write_u32(addr, desired);
        }
        return Some(current);
    }
    let mut buf = [0u8; 4];
    active::with_space(|space| space.read(memory::GuestAddr::new(addr), &mut buf)).ok()?;
    let current = u32::from_le_bytes(buf);
    if current == expected {
        active::with_space(|space| {
            space.write(memory::GuestAddr::new(addr), &desired.to_le_bytes())
        })
        .ok()?;
    }
    Some(current)
}

pub(crate) fn write(addr: u64, bytes: &[u8]) -> bool {
    let Some(kernel) = kernel() else {
        return false;
    };
    // SAFETY: `kernel` is the live boot kernel. The borrow ends with this call.
    unsafe { (*kernel).write_bytes(addr, bytes) };
    true
}

fn kernel() -> Option<*mut Kernel> {
    let kernel = active::with_rest(|rest| rest.kernel);
    if kernel.is_null() {
        None
    } else {
        Some(kernel)
    }
}
