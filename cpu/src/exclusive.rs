//! Exclusive monitor and 128-bit compare-and-swap.
//!
//! `stx*` returns 0 on success and 1 on failure. A failing address check does
//! not clear the monitor. On x86-64 a 16-byte access is `lock cmpxchg16b`.
//! The load writes the cell only when it already holds zero. Other hosts use
//! a plain read and compare-and-swap.

use std::mem::align_of;
use std::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering};

use crate::state::Cpu;

pub(crate) trait Cell {
    type Word: Copy;
    const ALIGN: u64;
    unsafe fn load_acq(addr: u64) -> Self::Word;
    unsafe fn store_rel(addr: u64, val: Self::Word);
    unsafe fn load_relax(addr: u64) -> Self::Word;
    unsafe fn cas(
        addr: u64,
        current: Self::Word,
        new: Self::Word,
    ) -> Result<Self::Word, Self::Word>;
    unsafe fn cas_weak(
        addr: u64,
        current: Self::Word,
        new: Self::Word,
    ) -> Result<Self::Word, Self::Word>;
    fn truncate(bits: u64) -> Self::Word;
}

macro_rules! cell {
    ($word:ty, $atomic:ty) => {
        impl Cell for $word {
            type Word = $word;
            const ALIGN: u64 = align_of::<$word>() as u64;

            unsafe fn load_acq(addr: u64) -> Self::Word {
                debug_assert!(addr % Self::ALIGN == 0);
                unsafe { <$atomic>::from_ptr(addr as *mut $word).load(Ordering::Acquire) }
            }

            unsafe fn store_rel(addr: u64, val: Self::Word) {
                debug_assert!(addr % Self::ALIGN == 0);
                unsafe { <$atomic>::from_ptr(addr as *mut $word).store(val, Ordering::Release) }
            }

            unsafe fn load_relax(addr: u64) -> Self::Word {
                debug_assert!(addr % Self::ALIGN == 0);
                unsafe { <$atomic>::from_ptr(addr as *mut $word).load(Ordering::Relaxed) }
            }

            unsafe fn cas(
                addr: u64,
                current: Self::Word,
                new: Self::Word,
            ) -> Result<Self::Word, Self::Word> {
                debug_assert!(addr % Self::ALIGN == 0);
                unsafe {
                    <$atomic>::from_ptr(addr as *mut $word).compare_exchange(
                        current,
                        new,
                        Ordering::SeqCst,
                        Ordering::SeqCst,
                    )
                }
            }

            unsafe fn cas_weak(
                addr: u64,
                current: Self::Word,
                new: Self::Word,
            ) -> Result<Self::Word, Self::Word> {
                debug_assert!(addr % Self::ALIGN == 0);
                unsafe {
                    <$atomic>::from_ptr(addr as *mut $word).compare_exchange_weak(
                        current,
                        new,
                        Ordering::SeqCst,
                        Ordering::Relaxed,
                    )
                }
            }

            fn truncate(bits: u64) -> Self::Word {
                bits as $word
            }
        }
    };
}

cell!(u8, AtomicU8);
cell!(u16, AtomicU16);
cell!(u32, AtomicU32);
cell!(u64, AtomicU64);

fn monitor<T: Cell>(cpu: &mut Cpu, addr: u64, value: T::Word) -> u64
where
    u64: From<T::Word>,
{
    cpu.excl_addr = addr;
    let bits = u64::from(value);
    cpu.excl_val = bits;
    bits
}

fn store_exclusive<T: Cell>(cpu: &mut Cpu, addr: u64, val: T::Word) -> u32 {
    if cpu.excl_addr != addr {
        return 1;
    }
    cpu.excl_addr = !0;
    let expected = T::truncate(cpu.excl_val);
    u32::from(unsafe { T::cas(addr, expected, val) }.is_err())
}

/// `ldx8` / `stx8` / `lda8` / `stl8`, and the wider twins.
macro_rules! excl {
    ($ldx:ident, $stx:ident, $lda:ident, $stl:ident, $ty:ty) => {
        /// Acquire load, then arm the exclusive monitor with that value.
        #[inline]
        pub unsafe fn $ldx(cpu: &mut Cpu, addr: u64) -> u64 {
            monitor::<$ty>(cpu, addr, unsafe { <$ty as Cell>::load_acq(addr) })
        }

        /// Store-exclusive. 0 means the swap stored `val`.
        #[inline]
        pub unsafe fn $stx(cpu: &mut Cpu, addr: u64, val: u64) -> u32 {
            store_exclusive::<$ty>(cpu, addr, val as $ty)
        }

        /// `lda*`. Acquire load. Does not arm the monitor.
        #[inline]
        pub unsafe fn $lda(addr: u64) -> u64 {
            u64::from(unsafe { <$ty as Cell>::load_acq(addr) })
        }

        /// `stl*`. Release store.
        #[inline]
        pub unsafe fn $stl(addr: u64, val: u64) {
            unsafe { <$ty as Cell>::store_rel(addr, val as $ty) }
        }
    };
}

excl!(ldx8, stx8, lda8, stl8, u8);
excl!(ldx16, stx16, lda16, stl16, u16);
excl!(ldx32, stx32, lda32, stl32, u32);
excl!(ldx64, stx64, lda64, stl64, u64);

/// `ldxp128`. The low half is `excl_val` and the high half is `excl_val_hi`.
///
/// This target has no 128-bit atomic type. On x86-64 the access is
/// `lock cmpxchg16b`, and the load writes the cell only when it already
/// holds zero. Other hosts use a plain read and compare-and-swap.
#[inline]
pub unsafe fn ldxp128(cpu: &mut Cpu, addr: u64) -> u128 {
    debug_assert!(addr % 16 == 0);
    let value = unsafe { load128(addr) };
    cpu.excl_addr = addr;
    cpu.excl_val = value as u64;
    cpu.excl_val_hi = (value >> 64) as u64;
    value
}

/// `stxp128`.
#[inline]
pub unsafe fn stxp128(cpu: &mut Cpu, addr: u64, lo: u64, hi: u64) -> u32 {
    if cpu.excl_addr != addr {
        return 1;
    }
    cpu.excl_addr = !0;
    debug_assert!(addr % 16 == 0);
    let expected = (u128::from(cpu.excl_val_hi) << 64) | u128::from(cpu.excl_val);
    let next = (u128::from(hi) << 64) | u128::from(lo);
    u32::from(unsafe { cas128(addr, expected, next) }.is_err())
}

/// Compare-and-swap of one aligned 16-byte cell. `Ok` means `next` was stored.
unsafe fn cas128(addr: u64, expected: u128, next: u128) -> Result<u128, u128> {
    #[cfg(target_arch = "x86_64")]
    {
        let mut lo = expected as u64;
        let mut hi = (expected >> 64) as u64;
        let success: u8;
        let mut new_lo = next as u64;
        let new_hi = (next >> 64) as u64;
        unsafe {
            // `rbx` is reserved by LLVM, so the asm saves it around the instruction.
            core::arch::asm!(
                "push rbx",
                "mov rbx, {new_lo}",
                "lock cmpxchg16b [{ptr}]",
                "setz {success}",
                "mov {new_lo}, rbx",
                "pop rbx",
                ptr = in(reg) addr as *mut u8,
                inout("rax") lo,
                inout("rdx") hi,
                new_lo = inout(reg) new_lo,
                in("rcx") new_hi,
                success = lateout(reg_byte) success,
            );
        }
        let _ = new_lo;
        let observed = u128::from(lo) | (u128::from(hi) << 64);
        if success != 0 {
            Ok(expected)
        } else {
            Err(observed)
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let current = unsafe { (addr as *const u128).read_unaligned() };
        if current == expected {
            unsafe { (addr as *mut u128).write_unaligned(next) };
            Ok(expected)
        } else {
            Err(current)
        }
    }
}

unsafe fn load128(addr: u64) -> u128 {
    match unsafe { cas128(addr, 0, 0) } {
        Ok(_) => 0,
        Err(value) => value,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exclusive_succeeds_once_and_rejects_a_stale_value() {
        let mut slot = 5u64;
        let addr = &mut slot as *mut u64 as u64;
        let mut cpu = Cpu::new();
        assert_eq!(unsafe { ldx64(&mut cpu, addr) }, 5);
        assert_eq!(cpu.excl_addr, addr);
        assert_eq!(cpu.excl_val, 5);
        assert_eq!(unsafe { stx64(&mut cpu, addr, 9) }, 0);
        assert_eq!(slot, 9);
        assert_eq!(unsafe { stx64(&mut cpu, addr, 1) }, 1);
        assert_eq!(slot, 9);

        assert_eq!(unsafe { ldx64(&mut cpu, addr) }, 9);
        slot = 7;
        assert_eq!(unsafe { stx64(&mut cpu, addr, 4) }, 1);
        assert_eq!(slot, 7);
    }

    #[test]
    fn wrong_address_keeps_the_monitor() {
        let mut slot = 3u64;
        let mut other = 8u64;
        let addr = &mut slot as *mut u64 as u64;
        let elsewhere = &mut other as *mut u64 as u64;
        let mut cpu = Cpu::new();
        unsafe { ldx64(&mut cpu, addr) };
        assert_eq!(unsafe { stx64(&mut cpu, elsewhere, 1) }, 1);
        assert_eq!(other, 8);
        assert_eq!(cpu.excl_addr, addr);
        assert_eq!(unsafe { stx64(&mut cpu, addr, 6) }, 0);
        assert_eq!(slot, 6);
    }

    #[test]
    fn pair_exclusive_splits_the_halves() {
        #[repr(C, align(16))]
        struct Pair(u128);
        let mut slot = Pair(1 | (2u128 << 64));
        let addr = &mut slot as *mut Pair as u64;
        let mut cpu = Cpu::new();
        let loaded = unsafe { ldxp128(&mut cpu, addr) };
        assert_eq!(loaded, slot.0);
        assert_eq!(cpu.excl_val, 1);
        assert_eq!(cpu.excl_val_hi, 2);
        assert_eq!(unsafe { stxp128(&mut cpu, addr, 3, 4) }, 0);
        assert_eq!(slot.0, 3 | (4u128 << 64));
        assert_eq!(unsafe { stxp128(&mut cpu, addr, 0, 0) }, 1);
        assert_eq!(slot.0, 3 | (4u128 << 64));

        slot.0 = 0;
        assert_eq!(unsafe { ldxp128(&mut cpu, addr) }, 0);
        assert_eq!(slot.0, 0);
    }
}
