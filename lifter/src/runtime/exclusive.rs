//! Atomic guest exclusives retain the original value-based monitor semantics.
//! Ordered 128-bit variants use the shared CX16/atomic-load CPU owner.
use super::{base, gpr, put_gpr};
use crate::bits::bits;
use cpu::Cpu;
use std::sync::atomic::{AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering::SeqCst};

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Load { size: u32, monitor: bool },
    Store { size: u32, monitor: bool },
    LoadPair { wide: bool },
    StorePair { wide: bool },
    Cas { size: u32 },
    CasPair { wide: bool },
}

pub(super) fn decode(w: u32) -> Option<Kind> {
    if w & 0x3f00_0000 != 0x0800_0000 {
        return None;
    }
    let size = bits(w, 30, 2);
    let ordered = bits(w, 23, 1) != 0;
    let load = bits(w, 22, 1) != 0;
    let pair = bits(w, 21, 1) != 0;
    let rs = bits(w, 16, 5);
    let rt2 = bits(w, 10, 5);
    let rt = bits(w, 0, 5);
    if pair {
        return if ordered && rt2 == 31 {
            Some(Kind::Cas { size })
        } else if ordered {
            None
        } else if size >= 2 {
            if load && rs == 31 {
                Some(Kind::LoadPair { wide: size == 3 })
            } else if !load {
                Some(Kind::StorePair { wide: size == 3 })
            } else {
                None
            }
        } else if rt2 == 31 && (rs | rt) & 1 == 0 {
            Some(Kind::CasPair { wide: size == 1 })
        } else {
            None
        };
    }
    if rt2 != 31 || (load || ordered) && rs != 31 {
        return None;
    }
    if load {
        Some(Kind::Load {
            size,
            monitor: !ordered,
        })
    } else {
        Some(Kind::Store {
            size,
            monitor: !ordered,
        })
    }
}

pub(super) unsafe fn execute(c: &mut Cpu, w: u32, op: Kind) {
    let addr = base(c, bits(w, 5, 5) as usize);
    let rs = bits(w, 16, 5) as usize;
    let rt2 = bits(w, 10, 5) as usize;
    let rt = bits(w, 0, 5) as usize;
    let a = gpr(c, rt);
    let b = gpr(c, rt2);
    let expected = gpr(c, rs);
    unsafe {
        match op {
            Kind::Load { size, monitor } => {
                let value = match (monitor, size) {
                    (true, 0) => cpu::ldx8(c, addr),
                    (true, 1) => cpu::ldx16(c, addr),
                    (true, 2) => cpu::ldx32(c, addr),
                    (true, _) => cpu::ldx64(c, addr),
                    (false, 0) => cpu::lda8(addr),
                    (false, 1) => cpu::lda16(addr),
                    (false, 2) => cpu::lda32(addr),
                    (false, _) => cpu::lda64(addr),
                };
                put_gpr(c, rt, size == 3, value);
            }
            Kind::Store { size, monitor } => {
                if monitor {
                    let status = match size {
                        0 => cpu::stx8(c, addr, a),
                        1 => cpu::stx16(c, addr, a),
                        2 => cpu::stx32(c, addr, a),
                        _ => cpu::stx64(c, addr, a),
                    };
                    put_gpr(c, rs, false, status.into());
                } else {
                    match size {
                        0 => cpu::stl8(addr, a),
                        1 => cpu::stl16(addr, a),
                        2 => cpu::stl32(addr, a),
                        _ => cpu::stl64(addr, a),
                    }
                }
            }
            Kind::LoadPair { wide } => {
                let (lo, hi) = if wide {
                    let v = cpu::ldxp128(c, addr);
                    (v as u64, (v >> 64) as u64)
                } else {
                    let v = cpu::ldx64(c, addr);
                    (v, v >> 32)
                };
                put_gpr(c, rt, wide, lo);
                put_gpr(c, rt2, wide, hi);
            }
            Kind::StorePair { wide } => {
                let status = if wide {
                    cpu::stxp128(c, addr, a, b)
                } else {
                    cpu::stx64(c, addr, pair32(a, b))
                };
                put_gpr(c, rs, false, status.into());
            }
            Kind::Cas { size } => {
                let value = match size {
                    0 => observe(AtomicU8::from_ptr(addr as *mut u8).compare_exchange(
                        expected as u8,
                        a as u8,
                        SeqCst,
                        SeqCst,
                    ))
                    .into(),
                    1 => observe(AtomicU16::from_ptr(addr as *mut u16).compare_exchange(
                        expected as u16,
                        a as u16,
                        SeqCst,
                        SeqCst,
                    ))
                    .into(),
                    2 => observe(AtomicU32::from_ptr(addr as *mut u32).compare_exchange(
                        expected as u32,
                        a as u32,
                        SeqCst,
                        SeqCst,
                    ))
                    .into(),
                    _ => observe(
                        AtomicU64::from_ptr(addr as *mut u64)
                            .compare_exchange(expected, a, SeqCst, SeqCst),
                    ),
                };
                put_gpr(c, rs, size == 3, value);
            }
            Kind::CasPair { wide } => {
                let expect_hi = gpr(c, rs + 1);
                let next_hi = gpr(c, rt + 1);
                let (lo, hi) = if wide {
                    let value = observe(cpu::cas128(
                        addr,
                        pair64(expected, expect_hi),
                        pair64(a, next_hi),
                    ));
                    (value as u64, (value >> 64) as u64)
                } else {
                    let value = observe(AtomicU64::from_ptr(addr as *mut u64).compare_exchange(
                        pair32(expected, expect_hi),
                        pair32(a, next_hi),
                        SeqCst,
                        SeqCst,
                    ));
                    (value, value >> 32)
                };
                put_gpr(c, rs, wide, lo);
                put_gpr(c, rs + 1, wide, hi);
            }
        }
    }
}

fn pair32(a: u64, b: u64) -> u64 {
    (a & u64::from(u32::MAX)) | (b << 32)
}
fn pair64(a: u64, b: u64) -> u128 {
    u128::from(a) | (u128::from(b) << 64)
}
fn observe<T>(result: Result<T, T>) -> T {
    match result {
        Ok(v) | Err(v) => v,
    }
}
