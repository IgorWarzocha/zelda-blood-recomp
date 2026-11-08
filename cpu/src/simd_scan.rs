//! Multi-lane integer AdvSIMD walks (`sl_gen`, dot product, across-vector).

use crate::simd_int::lop;
use crate::simd_sat::{lmask, lsx, pmul64};
use crate::simd_view::{lane_get, lane_set};
use crate::state::Cpu;

pub fn sl_gen(
    cpu: &mut Cpu,
    op: i32,
    sz: i32,
    ne: i32,
    d: i32,
    szd: i32,
    offd: i32,
    keep: bool,
    n: i32,
    szn: i32,
    offn: i32,
    m: i32,
    szm: i32,
    offm: i32,
    bidx: i32,
    bimm: u64,
) {
    let source = cpu.vreg(n);
    let other = if m >= 0 { cpu.vreg(m) } else { 0 };
    let old = cpu.vreg(d);
    let mut result = if keep { old } else { 0 };
    let mut lane = 0i32;
    while lane < ne {
        let y = if m < 0 {
            bimm
        } else {
            let index = if bidx >= 0 { bidx } else { offm + lane };
            lane_get(other, szm as u32, index as u32)
        };
        let value = lop(
            op,
            sz as u32,
            lane_get(source, szn as u32, (offn + lane) as u32),
            y,
            lane_get(old, szd as u32, (offd + lane) as u32),
        );
        lane_set(&mut result, szd as u32, (offd + lane) as u32, value);
        lane += 1;
    }
    cpu.set_vreg(d, result);
}

/// `sl_dot`. Four byte products accumulate into each 32-bit lane.
pub fn sl_dot(cpu: &mut Cpu, unsigned: bool, q: i32, d: i32, n: i32, m: i32) {
    let a = cpu.vreg(n);
    let b = cpu.vreg(m);
    let old = cpu.vreg(d);
    let mut result = 0u128;
    let lanes = 2i32 << q;
    for i in 0..lanes {
        let mut sum = lane_get(old, 2, i as u32) as u32;
        for j in 0..4 {
            let x = lane_get(a, 0, (4 * i + j) as u32);
            let y = lane_get(b, 0, (4 * i + j) as u32);
            let sx = if unsigned { x as i32 } else { lsx(x, 0) as i32 };
            let sy = if unsigned { y as i32 } else { lsx(y, 0) as i32 };
            sum = sum.wrapping_add(sx.wrapping_mul(sy) as u32);
        }
        lane_set(&mut result, 2, i as u32, u64::from(sum));
    }
    cpu.set_vreg(d, result);
}

/// `sl_addlp`. Pairwise long add. `accumulate` adds the old wider lane.
pub fn sl_addlp(cpu: &mut Cpu, unsigned: bool, accumulate: bool, q: i32, sz: i32, d: i32, n: i32) {
    let a = cpu.vreg(n);
    let old = cpu.vreg(d);
    let mut result = 0u128;
    let pairs = (4i32 << q) >> sz;
    for i in 0..pairs {
        let x = lane_get(a, sz as u32, (2 * i) as u32);
        let y = lane_get(a, sz as u32, (2 * i + 1) as u32);
        let sum = if unsigned {
            x.wrapping_add(y)
        } else {
            lsx(x, sz as u32).wrapping_add(lsx(y, sz as u32)) as u64
        };
        let acc = if accumulate {
            lane_get(old, (sz + 1) as u32, i as u32)
        } else {
            0
        };
        lane_set(
            &mut result,
            (sz + 1) as u32,
            i as u32,
            sum.wrapping_add(acc),
        );
    }
    cpu.set_vreg(d, result);
}

/// `sl_across`. `op` 0 is ADDV, 1 is a long add, 2 is max, 3 is min.
pub fn sl_across(cpu: &mut Cpu, op: i32, unsigned: bool, q: i32, sz: i32, d: i32, n: i32) {
    let a = cpu.vreg(n);
    let lanes = (8i32 << q) >> sz;
    let mut acc = if unsigned {
        lane_get(a, sz as u32, 0) as i64
    } else {
        lsx(lane_get(a, sz as u32, 0), sz as u32)
    };
    for i in 1..lanes {
        let x = if unsigned {
            lane_get(a, sz as u32, i as u32) as i64
        } else {
            lsx(lane_get(a, sz as u32, i as u32), sz as u32)
        };
        acc = if op <= 1 {
            acc.wrapping_add(x)
        } else if op == 2 {
            if unsigned {
                if (x as u64) > (acc as u64) {
                    x
                } else {
                    acc
                }
            } else if x > acc {
                x
            } else {
                acc
            }
        } else if unsigned {
            if (x as u64) < (acc as u64) {
                x
            } else {
                acc
            }
        } else if x < acc {
            x
        } else {
            acc
        };
    }
    let mask_sz = if op == 1 { (sz + 1) as u32 } else { sz as u32 };
    cpu.set_vreg(d, u128::from((acc as u64) & lmask(mask_sz.min(3))));
}

/// `sl_pmull64`. 64×64 carry-less product into a 128-bit register. `part` selects the half.
pub fn sl_pmull64(cpu: &mut Cpu, part: i32, d: i32, n: i32, m: i32) {
    let (lo, hi) = pmul64(
        lane_get(cpu.vreg(n), 3, part as u32),
        lane_get(cpu.vreg(m), 3, part as u32),
    );
    cpu.set_vreg(d, (u128::from(hi) << 64) | u128::from(lo));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::simd::Lop;

    #[test]
    fn lane_loop_keeps_untouched_bytes() {
        let mut cpu = Cpu::new();
        cpu.set_vreg(1, 0x10);
        cpu.set_vreg(2, 0x20);
        cpu.set_vreg(0, 0xaa_bb);
        sl_gen(
            &mut cpu,
            Lop::Uqadd as i32,
            0,
            1,
            0,
            0,
            0,
            true,
            1,
            0,
            0,
            2,
            0,
            0,
            -1,
            0,
        );
        assert_eq!(cpu.vs8(0), 0x30);
        assert_eq!(lane_get(cpu.vreg(0), 0, 1), 0xaa);
    }
}
