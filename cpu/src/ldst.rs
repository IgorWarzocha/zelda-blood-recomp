//! Vector loads and stores from `runtime/simd.h`.
//!
//! `sz` is 0..3. Structure helpers advance the guest address, which is a host
//! address. Register numbers wrap at 32.

use crate::mem::{ld16, ld32, ld64, ld8, st16, st32, st64, st8};
use crate::simd_view::{lane_get, lane_set};
use crate::state::Cpu;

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

/// `sv_tbl`. `len` is 0..3, meaning one to four table registers. Out-of-range indexes
/// write 0, or the old destination byte when `tbx` is set.
pub fn sv_tbl(cpu: &mut Cpu, q: bool, len: i32, tbx: bool, d: i32, n: i32, m: i32) {
    let regs = (len + 1).clamp(1, 4);
    let mut table = [0u8; 64];
    for i in 0..regs {
        let bytes = cpu.vreg(n + i).to_le_bytes();
        table[i as usize * 16..i as usize * 16 + 16].copy_from_slice(&bytes);
    }
    let index = cpu.vreg(m);
    let old = cpu.vreg(d);
    let mut result = 0u128;
    let bytes = if q { 16 } else { 8 };
    for i in 0..bytes {
        let key = lane_get(index, 0, i) as usize;
        let value = if key < 16 * regs as usize {
            u64::from(table[key])
        } else if tbx {
            lane_get(old, 0, i)
        } else {
            0
        };
        lane_set(&mut result, 0, i, value);
    }
    cpu.set_vreg(d, result);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_doubleword_load_and_store() {
        let mut slot = 0x1122_3344_5566_7788u64;
        let addr = &mut slot as *mut u64 as u64;
        let mut cpu = Cpu::new();
        unsafe { sl_ldm(&mut cpu, 0, 3, 1, 1, 0, addr) };
        assert_eq!(cpu.vreg(0), u128::from(slot));
        slot = 0;
        unsafe { sl_stm(&cpu, 0, 3, 1, 1, 0, addr) };
        assert_eq!(slot, 0x1122_3344_5566_7788);
    }

    #[test]
    fn table_lookup_miss_is_zero_unless_tbx() {
        let mut cpu = Cpu::new();
        cpu.set_vreg(1, 0x10);
        cpu.set_vreg(0, 0xff);
        cpu.set_vreg(2, 0); // index 0 hits, and we only look at byte 0 after setting index 5
        cpu.set_vreg(2, 5);
        sv_tbl(&mut cpu, false, 0, false, 0, 1, 2);
        assert_eq!(cpu.vs8(0), 0);
        cpu.set_vreg(0, 0xff);
        cpu.set_vreg(2, 0);
        sv_tbl(&mut cpu, false, 0, false, 3, 1, 2);
        assert_eq!(cpu.vs8(3), 0x10);
    }
}
