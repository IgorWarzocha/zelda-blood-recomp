//! Guest loads, stores, the exclusive monitor, and LSE min/max.
//!
//! Guest addresses are host addresses, as in `runtime/cpu.h`.
//!
//! # Safety
//! Each address must point at mapped memory of the access size and may be
//! unaligned for the plain loads and stores. Exclusive and atomic helpers
//! require natural alignment: 1, 2, 4, 8, or 16 bytes. A 128-bit exclusive
//! is a 16-byte `cmpxchg16b`. The monitor is `excl_addr`, `excl_val`, and
//! `excl_val_hi` on one [`Cpu`](crate::Cpu). It is not shared between CPUs.
//! `stx*` returns 0 on success and 1 on failure. A failing address check does
//! not clear the monitor; a matching address clears it before the compare
//! and swap.

use std::mem::align_of;
use std::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, AtomicU8, Ordering};

use crate::state::Cpu;

/// `LD8`.
#[inline]
pub unsafe fn ld8(addr: u64) -> u8 {
    unsafe { (addr as *const u8).read_unaligned() }
}

/// `LD16`.
#[inline]
pub unsafe fn ld16(addr: u64) -> u16 {
    unsafe { (addr as *const u16).read_unaligned() }
}

/// `LD32`.
#[inline]
pub unsafe fn ld32(addr: u64) -> u32 {
    unsafe { (addr as *const u32).read_unaligned() }
}

/// `LD64`.
#[inline]
pub unsafe fn ld64(addr: u64) -> u64 {
    unsafe { (addr as *const u64).read_unaligned() }
}

/// `LD128`.
#[inline]
pub unsafe fn ld128(addr: u64) -> u128 {
    unsafe { (addr as *const u128).read_unaligned() }
}

/// `ST8`.
#[inline]
pub unsafe fn st8(addr: u64, val: u8) {
    unsafe { (addr as *mut u8).write_unaligned(val) }
}

/// `ST16`.
#[inline]
pub unsafe fn st16(addr: u64, val: u16) {
    unsafe { (addr as *mut u16).write_unaligned(val) }
}

/// `ST32`.
#[inline]
pub unsafe fn st32(addr: u64, val: u32) {
    unsafe { (addr as *mut u32).write_unaligned(val) }
}

/// `ST64`.
#[inline]
pub unsafe fn st64(addr: u64, val: u64) {
    unsafe { (addr as *mut u64).write_unaligned(val) }
}

/// `ST128`.
#[inline]
pub unsafe fn st128(addr: u64, val: u128) {
    unsafe { (addr as *mut u128).write_unaligned(val) }
}

trait Cell {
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

fn minmax<T, F>(addr: u64, val: T, pick: F) -> T
where
    T: Cell<Word = T> + Copy,
    F: Fn(T, T) -> T,
{
    let mut old = unsafe { T::load_relax(addr) };
    loop {
        let next = pick(old, val);
        match unsafe { T::cas_weak(addr, old, next) } {
            Ok(_) => return old,
            Err(current) => old = current,
        }
    }
}

macro_rules! minmax_fns {
    ($smax:ident, $smin:ident, $umax:ident, $umin:ident, $ty:ty, $signed:ty) => {
        /// Signed maximum. Returns the value observed before the successful swap.
        #[inline]
        pub unsafe fn $smax(addr: u64, val: $ty) -> $ty {
            minmax(addr, val, |old, val| {
                if (old as $signed) > (val as $signed) {
                    old
                } else {
                    val
                }
            })
        }

        /// Signed minimum.
        #[inline]
        pub unsafe fn $smin(addr: u64, val: $ty) -> $ty {
            minmax(addr, val, |old, val| {
                if (old as $signed) < (val as $signed) {
                    old
                } else {
                    val
                }
            })
        }

        /// Unsigned maximum.
        #[inline]
        pub unsafe fn $umax(addr: u64, val: $ty) -> $ty {
            minmax(addr, val, |old, val| if old > val { old } else { val })
        }

        /// Unsigned minimum.
        #[inline]
        pub unsafe fn $umin(addr: u64, val: $ty) -> $ty {
            minmax(addr, val, |old, val| if old < val { old } else { val })
        }
    };
}

minmax_fns!(
    atomic_smax8,
    atomic_smin8,
    atomic_umax8,
    atomic_umin8,
    u8,
    i8
);
minmax_fns!(
    atomic_smax16,
    atomic_smin16,
    atomic_umax16,
    atomic_umin16,
    u16,
    i16
);
minmax_fns!(
    atomic_smax32,
    atomic_smin32,
    atomic_umax32,
    atomic_umin32,
    u32,
    i32
);
minmax_fns!(
    atomic_smax64,
    atomic_smin64,
    atomic_umax64,
    atomic_umin64,
    u64,
    i64
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unaligned_loads_round_trip() {
        let mut buf = [0u8, 0x78, 0x56, 0x34, 0x12, 0xab, 0xcd];
        let base = buf.as_mut_ptr() as u64;
        assert_eq!(unsafe { ld32(base + 1) }, 0x1234_5678);
        unsafe { st16(base + 5, 0xeeff) };
        assert_eq!(buf[5], 0xff);
        assert_eq!(buf[6], 0xee);
        assert_eq!(unsafe { ld8(base + 2) }, 0x56);
    }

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

    #[test]
    fn signed_and_unsigned_minmax() {
        let mut slot = 0xffu8;
        let addr = &mut slot as *mut u8 as u64;
        assert_eq!(unsafe { atomic_smin8(addr, 1) }, 0xff);
        assert_eq!(slot, 0xff);
        assert_eq!(unsafe { atomic_smax8(addr, 1) }, 0xff);
        assert_eq!(slot, 1);

        slot = 5;
        assert_eq!(unsafe { atomic_umin8(addr, 3) }, 5);
        assert_eq!(slot, 3);
        assert_eq!(unsafe { atomic_umax8(addr, 9) }, 3);
        assert_eq!(slot, 9);

        let mut wide = 5u64;
        let wide_addr = &mut wide as *mut u64 as u64;
        assert_eq!(unsafe { atomic_smin64(wide_addr, (-1i64) as u64) }, 5);
        assert_eq!(wide as i64, -1);
        assert_eq!(unsafe { lda64(wide_addr) }, wide);
        unsafe { stl64(wide_addr, 11) };
        assert_eq!(wide, 11);
    }
}
