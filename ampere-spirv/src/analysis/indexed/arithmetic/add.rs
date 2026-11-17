//! Low-word additions and their matched high-word carry consumers.
use super::*;

pub(super) fn offset(value: Option<ScalarExpr>, shift: u32) -> Option<GlobalDisplacement> {
    let value = match value {
        Some(value) => ScalarExpr::binary(ScalarOp::Shl, value, ScalarExpr::constant(shift))?,
        // LEA.low shifts before adding the low CB word. An opaque U32
        // index still has a complete unsigned result domain. Keep a nonempty,
        // invocation-varying term, never an exact pointer or handle value.
        None => ScalarExpr::bounded(0, u32::MAX.checked_shl(shift)?),
    };
    GlobalDisplacement::constant(0).with_term(value)
}

fn same_root(a: &Origin, b: &Origin) -> bool {
    a.bank == b.bank
        && a.byte == b.byte
        && a.stride == b.stride
        && a.producer == b.producer
        && a.path == b.path
}

fn carry_inputs(w: Word, bank: &Bank<Origins, 1, 7>) -> Origins {
    let mut result = Origins::empty();
    let mut recognized = false;
    for (bit, other) in [(87, 77), (77, 87)] {
        let pred = w.bits(bit, 3) as usize;
        if pred >= 7 || w.bits(bit + 3, 1) != 0 {
            continue;
        }
        let first = &bank[pred];
        if w.bits(other, 4) == 15 {
            result.merge(first);
            result.1 |= first.0.iter().any(|o| o.part != 0);
            recognized = true;
            continue;
        }
        let second = w.bits(other, 3) as usize;
        if second >= 7 || w.bits(other + 3, 1) != 0 {
            continue;
        }
        let last = &bank[second];
        result.1 |= first.1 || last.1 || first.0.len() != 1 || last.0.len() != 1;
        for a in &first.0 {
            for b in &last.0 {
                if a.part == 0 && b.part == 2 && same_root(a, b) {
                    result.insert(Origin {
                        delta: if a.delta == b.delta {
                            a.delta.clone()
                        } else {
                            None
                        },
                        ..a.clone()
                    });
                } else {
                    result.1 = true;
                }
            }
        }
        recognized = true;
    }
    result.0.retain(|o| o.part == 0);
    result.1 |= !recognized || result.0.is_empty();
    result
}

pub(super) fn cb_high(w: Word, bank: &Bank<Origins, 1, 7>) -> Origins {
    // IMAD.X has one carry input, unlike IADD3.X's two carry predicates.
    let pred = w.bits(87, 3) as usize;
    if pred >= 7 || w.bits(90, 1) != 0 {
        return Origins::default();
    }
    let mut value = Origins::empty();
    value.1 = bank[pred].1 || bank[pred].0.is_empty();
    for low in &bank[pred].0 {
        if low.part == 0
            && low.bank == w.bits(54, 5) as u8
            && low.byte.checked_add(4) == Some(w.bits(38, 16))
        {
            value.insert(Origin {
                part: 1,
                ..low.clone()
            });
        } else {
            value.1 = true;
        }
    }
    value
}

pub(super) fn transfer(
    w: Word,
    g: &mut Bank<Origins>,
    u: &mut Bank<Origins>,
    carries: &mut [Bank<Origins, 1, 7>; 2],
    scalars: &scalars::State,
) {
    let op = w.opcode();
    let uniform = matches!(op, 0x290 | 0x890);
    let immediate = matches!(op, 0x810 | 0x890);
    let a = w.bits(24, 8) as usize;
    let b = w.bits(32, 8) as usize;
    let c = w.bits(64, 8) as usize;
    let cb = op == 0xa10;
    let scalar = |reg| {
        if uniform {
            scalars.uniform(reg)
        } else {
            scalars.register(reg)
        }
    };
    let scalar_b = if immediate {
        Some(ScalarExpr::constant(w.word(1)))
    } else if cb {
        ScalarExpr::cbuf(w.bits(54, 5) as u8, w.bits(38, 16))
    } else if op == 0xc10 {
        scalars.uniform(w.bits(32, 6) as usize)
    } else {
        scalar(b)
    };
    let scalars = [scalar(a), scalar_b, scalar(c)];
    let uniform_b = u[w.bits(32, 6) as usize].clone();
    let regs = if uniform { u } else { g };
    let sources = [
        regs[a].clone(),
        if immediate || cb {
            Origins::default()
        } else if op == 0xc10 {
            uniform_b
        } else {
            regs[b].clone()
        },
        regs[c].clone(),
    ];
    let bank = &mut carries[usize::from(uniform)];
    let negative = [
        w.bits(72, 1) != 0,
        !immediate && w.bits(63, 1) != 0,
        w.bits(75, 1) != 0,
    ];
    let extended = w.bits(74, 1) != 0;
    let mut result = Origins::empty();
    let mut complete = false;
    if !negative.iter().any(|v| *v) {
        let carry = extended.then(|| carry_inputs(w, bank));
        if cb
            && extended
            && scalars[0].as_ref().and_then(ScalarExpr::as_constant) == Some(0)
            && scalars[2].as_ref().and_then(ScalarExpr::as_constant) == Some(0)
        {
            let carry = carry.as_ref().unwrap();
            complete = !carry.1 && !carry.0.is_empty();
            for low in &carry.0 {
                if low.bank == w.bits(54, 5) as u8
                    && low.byte.checked_add(4) == Some(w.bits(38, 16))
                {
                    result.insert(Origin {
                        part: 1,
                        ..low.clone()
                    });
                } else {
                    complete = false;
                }
            }
        }
        for (slot, source) in sources.iter().enumerate() {
            let others_zero = scalars
                .iter()
                .enumerate()
                .all(|(i, s)| i == slot || s.as_ref().and_then(ScalarExpr::as_constant) == Some(0));
            let mut slot_complete = !source.1 && !source.0.is_empty();
            for origin in &source.0 {
                if !extended {
                    let mut delta = origin.delta.clone();
                    if origin.part == 0 {
                        for (i, scalar) in scalars.iter().enumerate() {
                            if i != slot {
                                delta = delta.and_then(|d| d.with_term(scalar.clone()?));
                            }
                        }
                    } else if !others_zero {
                        delta = None;
                    }
                    result.insert(Origin {
                        delta,
                        ..origin.clone()
                    });
                } else if origin.part == 1 && others_zero {
                    let carry = carry.as_ref().unwrap();
                    slot_complete &= !carry.1 && carry.0.len() == 1 && source.0.len() == 1;
                    for low in &carry.0 {
                        if same_root(origin, low) {
                            result.insert(Origin {
                                part: 1,
                                ..low.clone()
                            });
                        } else {
                            slot_complete = false;
                        }
                    }
                } else {
                    slot_complete = false;
                }
            }
            complete |= slot_complete;
        }
    }
    // Retain may-candidates even where the complete arithmetic is unsupported.
    if !complete {
        for (slot, source) in sources.iter().enumerate() {
            if !negative[slot] {
                for origin in &source.0 {
                    result.insert(Origin {
                        delta: None,
                        ..origin.clone()
                    });
                }
            }
        }
    }
    result.1 = !complete || result.0.is_empty();
    regs[w.bits(16, 8) as usize] = result.clone();
    for bit in [81, 84] {
        let pred = w.bits(bit, 3) as usize;
        if pred < 7 {
            let mut value = if !extended {
                result.clone()
            } else {
                Origins::default()
            };
            if bit == 84 {
                for origin in &mut value.0 {
                    origin.part = 2;
                }
            }
            bank[pred] = value;
        }
    }
}
