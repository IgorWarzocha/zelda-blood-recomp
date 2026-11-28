//! Guest loads and stores.
//!
//! Guest addresses are host addresses. Plain loads and stores may be unaligned.

use crate::simd::{lane_get, lane_set};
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

// AdvSIMD structure helpers advance the guest address; register numbers wrap at 32.
/// `simd_ld`.
pub unsafe fn simd_ld(addr: u64, sz: i32) -> u64 {
    unsafe {
        match sz {
            0 => u64::from(ld8(addr)),
            1 => u64::from(ld16(addr)),
            2 => u64::from(ld32(addr)),
            _ => ld64(addr),
        }
    }
}

/// `simd_st`.
pub unsafe fn simd_st(addr: u64, sz: i32, value: u64) {
    unsafe {
        match sz {
            0 => st8(addr, value as u8),
            1 => st16(addr, value as u16),
            2 => st32(addr, value as u32),
            _ => st64(addr, value),
        }
    }
}

/// `sl_ldm`. Multiple structures. `selem` registers are interleaved, `rpt` times.
pub unsafe fn sl_ldm(cpu: &mut Cpu, q: i32, sz: i32, selem: i32, rpt: i32, t: i32, mut addr: u64) {
    let mut regs = [0u128; 4];
    let lanes = (8i32 << q) >> sz;
    for repeat in 0..rpt {
        for lane in 0..lanes {
            for element in 0..selem {
                let loaded = unsafe { simd_ld(addr, sz) };
                lane_set(
                    &mut regs[(repeat + element) as usize],
                    sz as u32,
                    lane as u32,
                    loaded,
                );
                addr += 1u64 << sz;
            }
        }
    }
    for i in 0..rpt + selem - 1 {
        cpu.set_vreg(t + i, regs[i as usize]);
    }
}

/// `sl_stm`.
pub unsafe fn sl_stm(cpu: &Cpu, q: i32, sz: i32, selem: i32, rpt: i32, t: i32, mut addr: u64) {
    let mut regs = [0u128; 4];
    for i in 0..rpt + selem - 1 {
        regs[i as usize] = cpu.vreg(t + i);
    }
    let lanes = (8i32 << q) >> sz;
    for repeat in 0..rpt {
        for lane in 0..lanes {
            for element in 0..selem {
                let value = lane_get(regs[(repeat + element) as usize], sz as u32, lane as u32);
                unsafe { simd_st(addr, sz, value) };
                addr += 1u64 << sz;
            }
        }
    }
}

/// `sl_lds`. One lane of each of `selem` registers.
pub unsafe fn sl_lds(cpu: &mut Cpu, sz: i32, selem: i32, index: i32, t: i32, addr: u64) {
    for element in 0..selem {
        let mut value = cpu.vreg(t + element);
        let loaded = unsafe { simd_ld(addr + ((element as u64) << sz), sz) };
        lane_set(&mut value, sz as u32, index as u32, loaded);
        cpu.set_vreg(t + element, value);
    }
}

/// `sl_sts`.
pub unsafe fn sl_sts(cpu: &Cpu, sz: i32, selem: i32, index: i32, t: i32, addr: u64) {
    for element in 0..selem {
        let value = lane_get(cpu.vreg(t + element), sz as u32, index as u32);
        unsafe { simd_st(addr + ((element as u64) << sz), sz, value) };
    }
}

/// `sl_ldr`. Replicate one loaded element into every lane.
pub unsafe fn sl_ldr(cpu: &mut Cpu, q: i32, sz: i32, selem: i32, t: i32, addr: u64) {
    let mut loaded = [0u64; 4];
    for element in 0..selem {
        loaded[element as usize] = unsafe { simd_ld(addr + ((element as u64) << sz), sz) };
    }
    let lanes = (8i32 << q) >> sz;
    for element in 0..selem {
        let mut value = 0u128;
        for lane in 0..lanes {
            lane_set(&mut value, sz as u32, lane as u32, loaded[element as usize]);
        }
        cpu.set_vreg(t + element, value);
    }
}
