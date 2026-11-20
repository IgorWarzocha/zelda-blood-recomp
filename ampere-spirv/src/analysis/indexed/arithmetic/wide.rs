//! IMAD.WIDE with a register-pair addend. A variable product is not a
//! zero-extended U32 term: keep the pointer path, not a truncated extent.
use super::*;

pub(super) fn transfer(
    w: Word,
    regs: &mut Bank<Origins>,
    carries: &mut Bank<Origins, 1, 7>,
    scalars: &scalars::State,
    uniform: bool,
) {
    let destination = w.bits(16, 8) as usize;
    let source = w.bits(64, 8) as usize;
    let multiplicand = w.bits(24, 8) as usize;
    let multiplier = w.bits(32, 8) as usize;
    let limit = if uniform { 63 } else { 255 };
    let immediate = matches!(w.opcode(), 0x825 | 0x8a5);
    let signed = w.bits(73, 1) != 0;
    let carry = w.bits(81, 3) as usize;
    let supported = w.bits(72, 1) == 0
        && w.bits(74, 7) == 0
        && (!signed || carry == 7)
        && destination % 2 == 0
        && destination + 1 < limit
        && source + 1 < limit
        && multiplicand <= limit
        && (immediate || multiplier <= limit);
    let mut value = if supported {
        pair(regs, source)
    } else {
        Origins::default()
    };
    if !value.0.is_empty() {
        let constant = |register| {
            let expr = if uniform {
                scalars.uniform(register)
            } else {
                scalars.register(register)
            };
            expr.and_then(|expr| expr.as_constant())
        };
        let a = constant(multiplicand);
        let b = if immediate {
            Some(w.word(1))
        } else {
            constant(multiplier)
        };
        let product = match (a, b) {
            (Some(0), _) | (_, Some(0)) => Some(0),
            (Some(a), Some(b)) if signed => Some(i64::from(a as i32) * i64::from(b as i32)),
            (Some(a), Some(b)) => i64::try_from(u64::from(a) * u64::from(b)).ok(),
            _ => None,
        };
        for origin in &mut value.0 {
            origin.delta = origin
                .delta
                .take()
                .and_then(|delta| delta.shifted(product?));
        }
    }
    if destination < limit {
        regs[destination] = value.clone();
    }
    if destination + 1 < limit {
        for origin in &mut value.0 {
            origin.part = 1;
        }
        regs[destination + 1] = value;
    }
    if carry < 7 {
        carries.reset(carry);
    }
}
