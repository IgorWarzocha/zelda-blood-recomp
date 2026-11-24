//! IMAD.WIDE adds a full-width product to its original pointer owner.
//! A static unsigned multiplier stays outside the wrapping U32 scalar DAG.
use super::*;

pub(super) fn transfer(
    w: Word,
    index: usize,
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
    let cbuf = w.opcode() == 0x625;
    let signed = w.bits(73, 1) != 0;
    let carry = w.bits(81, 3) as usize;
    let supported = w.bits(72, 1) == 0
        && w.bits(74, 7) == 0
        && (!signed || carry == 7)
        && destination % 2 == 0
        && destination + 1 < limit
        && (cbuf || source + 1 < limit)
        && multiplicand <= limit
        && (immediate || if cbuf { source } else { multiplier } <= limit)
        && (!cbuf || w.bits(54, 5) < CBUF_COUNT as u32);
    let mut value = if supported && cbuf {
        Origins::one(Origin {
            bank: w.bits(54, 5) as u8,
            byte: w.bits(38, 16),
            stride: 1 << 31,
            producer: index * 4,
            part: 0,
            path: PointerPath::default(),
            delta: Some(GlobalDisplacement::constant(0)),
        })
    } else if supported {
        pair(regs, source)
    } else {
        Origins::default()
    };
    if !value.0.is_empty() {
        let scalar = |register| {
            if uniform {
                scalars.uniform(register)
            } else {
                scalars.register(register)
            }
        };
        let a = scalar(multiplicand);
        let b = if immediate {
            Some(ScalarExpr::constant(w.word(1)))
        } else {
            scalar(if cbuf { source } else { multiplier })
        };
        for origin in &mut value.0 {
            origin.delta = origin
                .delta
                .take()
                .and_then(|delta| product(delta, a.clone(), b.clone(), signed));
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

fn product(
    delta: GlobalDisplacement,
    a: Option<ScalarExpr>,
    b: Option<ScalarExpr>,
    signed: bool,
) -> Option<GlobalDisplacement> {
    let constants = (
        a.as_ref().and_then(ScalarExpr::as_constant),
        b.as_ref().and_then(ScalarExpr::as_constant),
    );
    match constants {
        (Some(0), _) | (_, Some(0)) => Some(delta),
        (Some(a), Some(b)) if signed => delta.shifted(i64::from(a as i32) * i64::from(b as i32)),
        (Some(a), Some(b)) => delta.shifted(i64::try_from(u64::from(a) * u64::from(b)).ok()?),
        (Some(scale), _) if !signed => {
            delta.with_scaled_term(b.unwrap_or_else(|| ScalarExpr::bounded(0, u32::MAX)), scale)
        }
        (_, Some(scale)) if !signed => {
            delta.with_scaled_term(a.unwrap_or_else(|| ScalarExpr::bounded(0, u32::MAX)), scale)
        }
        _ => None,
    }
}
