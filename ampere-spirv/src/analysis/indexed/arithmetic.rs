//! Affine pointer provenance. Unknown offsets identify candidate leaf allocations,
//! but never supply an address for a subsequent CPU pointer-table read.
use super::*;

pub(super) fn address(w: Word, g: &[Origins; 256], u: &[Origins; 256]) -> Origins {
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
                for origin in &mut result.0 {
                    origin.delta = None;
                }
            }
            result
        }
        0x981 | 0x986 if w.bits(90, 1) != 0 => {
            let mut result = pair(g, reg);
            if w.bits(76, 1) == 0 && w.bits(if op == 0x986 { 64 } else { 32 }, 6) != 63 {
                for origin in &mut result.0 {
                    origin.delta = None;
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

pub(super) fn transfer(
    w: Word,
    index: usize,
    g: &mut [Origins; 256],
    u: &mut [Origins; 256],
    carries: &mut [[Origins; 7]; 2],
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
                            delta: Some(0),
                        })
                    } else {
                        Origins::default()
                    };
                }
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
        0xa11 if w.bits(80, 1) == 0 && w.bits(63, 1) == 0 => {
            // LEA index*scale + CB64.low, paired by its carry with a subsequent
            // CB64.high add. The fixed CB address is not the dynamic index.
            let value = Origins::one(Origin {
                bank: w.bits(54, 5) as u8,
                byte: w.bits(38, 16),
                stride: 1 << 31,
                producer: index * 4,
                part: 0,
                path: PointerPath::default(),
                delta: if w.bits(24, 8) == 255 { Some(0) } else { None },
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
            value.0.retain(|o| o.part == 0);
            if w.bits(24, 8) != if uniform { 63 } else { 255 } {
                for origin in &mut value.0 {
                    origin.delta = None;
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
            let mut value = Origins::default();
            let pred = w.bits(87, 3) as usize;
            if pred < 7 && w.bits(90, 1) == 0 {
                for low in &carries[0][pred].0 {
                    if low.part == 0
                        && low.bank == w.bits(54, 5) as u8
                        && low.byte.checked_add(4) == Some(w.bits(38, 16))
                    {
                        value.insert(Origin { part: 1, ..*low });
                    }
                }
            }
            g[dst] = value;
            let target = w.bits(81, 3) as usize;
            if target < 7 {
                carries[0][target].clear();
            }
        }
        0x210 | 0x810 | 0xa10 | 0xc10 | 0x290 | 0x890 => {
            let uniform = matches!(op, 0x290 | 0x890);
            let uniform_b = u[w.bits(32, 6) as usize].clone();
            let regs = if uniform { u } else { g };
            let bank = &mut carries[usize::from(uniform)];
            let immediate = matches!(op, 0x810 | 0x890);
            let a = w.bits(24, 8) as usize;
            let b = w.bits(32, 8) as usize;
            let c = w.bits(64, 8) as usize;
            let zero = if uniform { 63 } else { 255 };
            let sources = [
                regs[a].clone(),
                if immediate || op == 0xa10 {
                    Origins::default()
                } else if op == 0xc10 {
                    uniform_b
                } else {
                    regs[b].clone()
                },
                regs[c].clone(),
            ];
            let extended = w.bits(74, 1) != 0;
            let mut result = Origins::default();
            if op == 0xa10
                && extended
                && a == zero
                && c == zero
                && w.bits(63, 1) == 0
                && w.bits(72, 1) == 0
                && w.bits(75, 1) == 0
            {
                for low in carry_inputs(w, bank) {
                    if low.bank == w.bits(54, 5) as u8
                        && low.byte.checked_add(4) == Some(w.bits(38, 16))
                    {
                        result.insert(Origin { part: 1, ..low });
                    }
                }
            }
            for (slot, origins) in sources.iter().enumerate() {
                let negative = [
                    w.bits(72, 1) != 0,
                    !immediate && w.bits(63, 1) != 0,
                    w.bits(75, 1) != 0,
                ][slot];
                if negative {
                    continue;
                }
                for &origin in &origins.0 {
                    if !extended && origin.part <= 1 {
                        let exact = slot == 0 && c == zero && w.bits(75, 1) == 0 && immediate;
                        result.insert(Origin {
                            delta: if exact && origin.part == 0 {
                                origin
                                    .delta
                                    .and_then(|v| v.checked_add(i64::from(w.word(1))))
                            } else {
                                None
                            },
                            ..origin
                        });
                    } else if extended && origin.part == 1 {
                        let others_zero = (slot == 0 || a == zero)
                            && (slot == 1
                                || immediate && w.word(1) == 0
                                || !immediate && b == zero)
                            && (slot == 2 || c == zero)
                            && w.bits(72, 1) == 0
                            && w.bits(75, 1) == 0
                            && (immediate || w.bits(63, 1) == 0);
                        if others_zero {
                            for low in carry_inputs(w, bank) {
                                if low.producer == origin.producer
                                    && low.path == origin.path
                                    && low.bank == origin.bank
                                    && low.byte == origin.byte
                                    && low.stride == origin.stride
                                {
                                    result.insert(Origin { part: 1, ..low });
                                }
                            }
                        }
                    }
                }
            }
            regs[dst] = result.clone();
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
        0x225 | 0x825 | 0x2a5 | 0x8a5 => {
            let regs = if matches!(op, 0x2a5 | 0x8a5) { u } else { g };
            let mut value = pair(regs, w.bits(64, 8) as usize);
            for origin in &mut value.0 {
                origin.delta = None;
            }
            regs[dst] = value.clone();
            if dst < 254 {
                for origin in &mut value.0 {
                    origin.part = 1;
                }
                regs[dst + 1] = value;
            }
        }
        _ => return false,
    }
    true
}

fn carry_inputs(w: Word, bank: &[Origins; 7]) -> Vec<Origin> {
    let mut result = Vec::new();
    for (bit, other) in [(87, 77), (77, 87)] {
        let pred = w.bits(bit, 3) as usize;
        if pred < 7 && w.bits(bit + 3, 1) == 0 {
            for &first in bank[pred].0.iter().filter(|o| o.part == 0) {
                if w.bits(other, 4) == 15 {
                    result.push(first);
                    continue;
                }
                let second = w.bits(other, 3) as usize;
                if second < 7 && w.bits(other + 3, 1) == 0 {
                    for &last in bank[second].0.iter().filter(|o| o.part == 2) {
                        if (Origin {
                            part: 0,
                            delta: None,
                            ..first
                        }) == (Origin {
                            part: 0,
                            delta: None,
                            ..last
                        }) {
                            result.push(Origin {
                                delta: if first.delta == last.delta {
                                    first.delta
                                } else {
                                    None
                                },
                                ..first
                            });
                        }
                    }
                }
            }
        }
    }
    result
}
