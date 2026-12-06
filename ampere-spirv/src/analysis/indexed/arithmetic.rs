//! Affine pointer provenance. Unknown offsets identify candidate leaf allocations,
//! but never supply an address for a subsequent CPU pointer-table read.
use super::*;
mod add;
mod wide;

pub(super) fn address(
    w: Word,
    g: &Bank<Origins>,
    u: &Bank<Origins>,
    scalars: &scalars::State,
) -> Origins {
    consumer_address(w, g, u, scalars, None)
}

pub(super) fn consumer_address(
    w: Word,
    g: &Bank<Origins>,
    u: &Bank<Origins>,
    scalars: &scalars::State,
    mut opaque: Option<&mut bool>,
) -> Origins {
    let op = w.opcode();
    let reg = w.bits(24, 8) as usize;
    match op {
        0x9a8 | 0x98e
            if (op == 0x9a8 || reg == 255 && w.bits(91, 1) != 0) && w.bits(72, 1) != 0 =>
        {
            pair(u, w.bits(64, 6) as usize)
        }
        0x981 | 0x986 if w.bits(76, 1) == 0 && w.bits(72, 1) != 0 => {
            let mut result = pair(u, w.bits(if op == 0x986 { 64 } else { 32 }, 6) as usize);
            if reg != 255 {
                if w.bits(90, 1) != 0 {
                    for origin in &mut result.0 {
                        origin.delta = None;
                    }
                    return result;
                }
                for origin in &mut result.0 {
                    origin.delta = word_addend(
                        origin,
                        scalars.register(reg),
                        opaque.as_deref_mut().filter(|_| op == 0x981),
                    );
                }
            }
            result
        }
        0x981 | 0x986 if w.bits(90, 1) != 0 => {
            let mut result = pair(g, reg);
            if w.bits(76, 1) == 0 && w.bits(if op == 0x986 { 64 } else { 32 }, 6) != 63 {
                for origin in &mut result.0 {
                    origin.delta = if w.bits(72, 1) == 0 {
                        word_addend(
                            origin,
                            scalars.uniform(w.bits(if op == 0x986 { 64 } else { 32 }, 6) as usize),
                            opaque.as_deref_mut().filter(|_| op == 0x981),
                        )
                    } else {
                        None
                    };
                }
            }
            result
        }
        0x381 | 0x386 | 0x3a8 | 0x3a9 | 0x98e | 0xfae if w.bits(72, 1) != 0 || op == 0xfae => {
            pair(g, reg)
        }
        _ => Origins::default(),
    }
}

fn word_addend(
    origin: &Origin,
    term: Option<ScalarExpr>,
    opaque: Option<&mut bool>,
) -> Option<GlobalDisplacement> {
    // LDG's selected encoding adds a zero-extended 32-bit operand to the
    // 64-bit base. Loss of its scalar DAG (e.g. float-derived table index)
    // does not lose that address bound. This is not a fixed pointer hop.
    let base = origin.delta.clone()?;
    if let Some(term) = term {
        return base.with_term(term);
    }
    // Only the original private driver bank can lend this enclosure to
    // queued admission. Never narrow the candidate for a mutable table hop.
    if origin.bank != 0 || origin.path.depth != 0 {
        return None;
    }
    let opaque = opaque?;
    let delta = base.with_term(ScalarExpr::bounded(0, u32::MAX))?;
    *opaque = true;
    Some(delta)
}

pub(super) fn transfer(
    w: Word,
    index: usize,
    g: &mut Bank<Origins>,
    u: &mut Bank<Origins>,
    carries: &mut [Bank<Origins, 1, 7>; 2],
    scalars: &scalars::State,
) -> bool {
    let op = w.opcode();
    let dst = w.bits(16, 8) as usize;
    match op {
        0xab9 | 0xabb => {
            let count = if w.bits(73, 3) == 5 { 2 } else { 1 };
            for part in 0..count {
                if dst + part < 63 {
                    u[dst + part] = if count == 2 && (op == 0xab9 || w.bits(24, 6) == 63) {
                        Origins::one(Origin {
                            bank: w.bits(54, 5) as u8,
                            byte: w.bits(38, 16),
                            stride: 1 << 31,
                            producer: index * 4,
                            part: part as u8,
                            path: PointerPath::default(),
                            delta: Some(GlobalDisplacement::constant(0)),
                        })
                    } else {
                        Origins::default()
                    };
                }
            }
        }
        0xa02 if w.bits(72, 4) == 15 && w.bits(54, 5) == 0 && w.bits(38, 16) % 4 == 0 => {
            // `MOV Rd, c[0][byte]` loading one 32-bit half of a fixed driver
            // bank 64-bit pointer (e.g. `MOV R50, c[0][0xe0]; MOV R51, c[0][0xe4]`).
            // Fixed `producer = usize::MAX` lets the two consecutive halves pair
            // in `indexed::pair()` when both load the same aligned 8-byte `c[0]` slot.
            let byte = w.bits(38, 16);
            if dst < 255 {
                g[dst] = Origins::one(Origin {
                    bank: 0,
                    byte: byte & !7,
                    stride: 1 << 31,
                    producer: usize::MAX,
                    part: ((byte & 4) >> 2) as u8,
                    path: PointerPath::default(),
                    delta: Some(GlobalDisplacement::constant(0)),
                });
            }
        }
        0x202 | 0xc02 | 0x3c2 | 0xc82 => {
            let value = match op {
                0xc02 => u.get(w.word(1) as usize).cloned().unwrap_or_default(),
                0x3c2 => g[w.bits(24, 8) as usize].clone(),
                0xc82 => u[w.bits(32, 6) as usize].clone(),
                _ => g[w.bits(32, 8) as usize].clone(),
            };
            if matches!(op, 0x3c2 | 0xc82) {
                u[dst] = value;
            } else {
                g[dst] = value;
            }
        }
        0xa11
            if w.bits(80, 1) == 0
                && w.bits(74, 1) == 0
                && w.bits(72, 1) == 0
                && w.bits(63, 1) == 0 =>
        {
            // LEA index*scale + CB64.low, paired by its carry with a subsequent
            // CB64.high add. The fixed CB address is not the dynamic index.
            let value = Origins::one(Origin {
                bank: w.bits(54, 5) as u8,
                byte: w.bits(38, 16),
                stride: 1 << 31,
                producer: index * 4,
                part: 0,
                path: PointerPath::default(),
                delta: add::offset(scalars.register(w.bits(24, 8) as usize), w.bits(75, 5)),
            });
            g[dst] = value.clone();
            let target = w.bits(81, 3) as usize;
            if target < 7 {
                carries[0][target] = value;
            }
        }
        0x211 | 0xc11 | 0x291 if w.bits(80, 1) == 0 && w.bits(63, 1) == 0 => {
            let uniform = op == 0x291;
            let mut value = if uniform || op == 0xc11 {
                u[w.bits(32, 6) as usize].clone()
            } else {
                g[w.bits(32, 8) as usize].clone()
            };
            value.1 |= value.0.iter().any(|o| o.part != 0);
            value.0.retain(|o| o.part == 0);
            if w.bits(24, 8) != if uniform { 63 } else { 255 } {
                for origin in &mut value.0 {
                    origin.delta = origin.delta.clone().and_then(|d| {
                        let a = if uniform {
                            scalars.uniform(w.bits(24, 8) as usize)
                        } else {
                            scalars.register(w.bits(24, 8) as usize)
                        }?;
                        let shifted = ScalarExpr::binary(
                            ScalarOp::Shl,
                            a,
                            ScalarExpr::constant(w.bits(75, 5)),
                        )?;
                        d.with_term(shifted)
                    });
                }
            }
            if uniform {
                u[dst] = value.clone();
            } else {
                g[dst] = value.clone();
            }
            let target = w.bits(81, 3) as usize;
            if target < 7 {
                carries[usize::from(uniform)][target] = value;
            }
        }
        0x624
            if w.bits(74, 1) != 0
                && w.bits(24, 8) == 255
                && w.bits(64, 8) == 255
                && w.bits(75, 1) == 0 =>
        {
            // IMAD.X RZ*RZ + CB64.high + the low LEA's carry.
            let value = add::cb_high(w, &carries[0]);
            g[dst] = value;
            let target = w.bits(81, 3) as usize;
            if target < 7 {
                carries[0].reset(target);
            }
        }
        0x210 | 0x810 | 0xa10 | 0xc10 | 0x290 | 0x890 => {
            add::transfer(w, g, u, carries, scalars);
        }
        0x225 | 0x625 | 0x825 | 0x2a5 | 0x8a5 => {
            let uniform = matches!(op, 0x2a5 | 0x8a5);
            wide::transfer(
                w,
                index,
                if uniform { u } else { g },
                &mut carries[usize::from(uniform)],
                scalars,
                uniform,
            );
        }
        _ => return false,
    }
    true
}
