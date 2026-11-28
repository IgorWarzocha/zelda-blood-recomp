//! Exclusive monitor, 128-bit compare-and-swap, and LSE min/max.
//!
//! `stx*` returns 0 on success and 1 on failure. A failing address check does
//! not clear the monitor. On x86-64 a 16-byte store is `lock cmpxchg16b`.
//! A 16-byte exclusive load must not store: a same-value write faults a write
//! watch and forces writeback of a cell the guest did not change. Current
//! Intel and AMD Zen processors provide an atomic aligned 16-byte load.
//! Older x86-64 hosts keep `lock cmpxchg16b`, which stores only when the cell
//! is already zero. Other hosts use a plain read and compare-and-swap.

use std::mem::align_of;
use std::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering};

use crate::state::Cpu;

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
/// Supported x86-64 CPUs load without writing; older CPUs retain `cmpxchg16b`.
/// A store-exclusive still uses compare-and-swap even for the same value:
/// another core's monitor has to observe the store.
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
pub unsafe fn cas128(addr: u64, expected: u128, next: u128) -> Result<u128, u128> {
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
    #[cfg(target_arch = "x86_64")]
    if addr % 16 == 0 && atomic_load128_available() {
        return unsafe { load128_avx(addr) };
    }
    #[cfg(target_arch = "x86_64")]
    {
        match unsafe { cas128(addr, 0, 0) } {
            Ok(_) => 0,
            Err(value) => value,
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    unsafe {
        (addr as *const u128).read_unaligned()
    }
}

#[cfg(target_arch = "x86_64")]
fn atomic_load128_available() -> bool {
    static MODE: AtomicU8 = AtomicU8::new(0);
    match MODE.load(Ordering::Relaxed) {
        1 => true,
        2 => false,
        _ => {
            let available = supports_atomic_load128();
            MODE.store(if available { 1 } else { 2 }, Ordering::Relaxed);
            available
        }
    }
}

#[cfg(target_arch = "x86_64")]
fn supports_atomic_load128() -> bool {
    if !std::is_x86_feature_detected!("avx") {
        return false;
    }
    let leaf = std::arch::x86_64::__cpuid(0);
    let vendor = [leaf.ebx, leaf.edx, leaf.ecx];
    let name = vendor.map(u32::to_le_bytes).concat();
    match name.as_slice() {
        b"GenuineIntel" => true,
        b"AuthenticAMD" | b"HygonGenuine" => {
            let info = std::arch::x86_64::__cpuid(1);
            let base = (info.eax >> 8) & 0xf;
            let extended = (info.eax >> 20) & 0xff;
            base + extended >= 0x17
        }
        _ => false,
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx,sse2")]
#[inline(never)]
unsafe fn load128_avx(addr: u64) -> u128 {
    let vector: std::arch::x86_64::__m128i;
    // Atomicity is an instruction guarantee. An ordinary vector intrinsic can
    // be scalarized when returning u128 in two integer ABI registers.
    unsafe {
        std::arch::asm!(
            "vmovdqa {value}, [{address}]",
            value = out(xmm_reg) vector,
            address = in(reg) addr,
            options(readonly, nostack, preserves_flags),
        );
    }
    unsafe { std::mem::transmute(vector) }
}

// LSE min/max returns the value observed before the successful swap.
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
