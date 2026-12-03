//! Predicate expressions keep real Group-derived mask choices correlated.
use super::*;
use crate::decode::{Cmp, Guard};
use crate::interface::ScalarCmp;

fn boolean(op: ScalarOp, a: Value, b: Value) -> Value {
    let (left, right) = (
        a.as_ref().and_then(ScalarExpr::as_constant),
        b.as_ref().and_then(ScalarExpr::as_constant),
    );
    if op == ScalarOp::Or && (left == Some(1) || right == Some(1)) {
        return Some(ScalarExpr::constant(1));
    }
    if op == ScalarOp::And {
        if left == Some(1) {
            return b;
        }
        if right == Some(1) {
            return a;
        }
    }
    binary(op, a, b)
}

fn invert(value: Value) -> Value {
    binary(ScalarOp::Xor, value, Some(ScalarExpr::constant(1)))
}

fn lut(table: u8, a: Value, b: Value, c: Value) -> Value {
    let inputs = [a.clone(), b.clone(), c.clone()];
    let constants = inputs
        .each_ref()
        .map(|v| v.as_ref().and_then(ScalarExpr::as_constant));
    let dynamic: Vec<_> = constants
        .iter()
        .enumerate()
        .filter(|(_, v)| v.is_none())
        .map(|(i, _)| i)
        .collect();
    if dynamic.len() <= 1 {
        let base = constants
            .iter()
            .enumerate()
            .fold(0, |index, (i, v)| index | ((v.unwrap_or(0) & 1) << (2 - i)));
        let low = (table >> base) & 1;
        if let Some(&slot) = dynamic.first() {
            let high = (table >> (base | (1 << (2 - slot)))) & 1;
            return match (low, high) {
                (0, 1) => inputs[slot].clone(),
                (1, 0) => invert(inputs[slot].clone()),
                _ => Some(ScalarExpr::constant(u32::from(low))),
            };
        }
        return Some(ScalarExpr::constant(u32::from(low)));
    }
    match table {
        0 => Some(ScalarExpr::constant(0)),
        255 => Some(ScalarExpr::constant(1)),
        0xf0 => a,
        0xcc => b,
        0xaa => c,
        0x0f => invert(a),
        0x33 => invert(b),
        0x55 => invert(c),
        0xc0 => boolean(ScalarOp::And, a, b),
        0xfc => boolean(ScalarOp::Or, a, b),
        0x3c => boolean(ScalarOp::Xor, a, b),
        _ => {
            let a = binary(ScalarOp::Shl, a, Some(ScalarExpr::constant(2)));
            let b = binary(ScalarOp::Shl, b, Some(ScalarExpr::constant(1)));
            let index = binary(ScalarOp::Or, a, binary(ScalarOp::Or, b, c));
            let bit = binary(
                ScalarOp::Shr,
                Some(ScalarExpr::constant(u32::from(table))),
                index,
            );
            binary(ScalarOp::And, bit, Some(ScalarExpr::constant(1)))
        }
    }
}

impl State {
    pub(super) fn predicate(&self, guard: Guard) -> Value {
        let value = if guard.slot == 7 {
            Some(ScalarExpr::constant(1))
        } else {
            self.predicates[usize::from(guard.uniform)]
                .get(usize::from(guard.slot))
                .cloned()
                .flatten()
        };
        if guard.negate { invert(value) } else { value }
    }

    fn pred_write(&mut self, written: &mut [u8; 2], uniform: bool, target: u32, value: Value) {
        if target < 7 {
            written[usize::from(uniform)] |= 1 << target;
            self.predicates[usize::from(uniform)][target as usize] = value;
        }
    }

    fn predicate_field(&self, w: Word, bit: u32, uniform: bool) -> Value {
        self.predicate(Guard {
            slot: w.bits(bit, 3) as u8,
            negate: w.bits(bit + 3, 1) != 0,
            uniform,
        })
    }

    pub(super) fn predicate_step(&mut self, w: Word, instruction: &Inst) -> [u8; 2] {
        let mut written = [0; 2];
        match *instruction {
            Inst::SetPred {
                dest,
                second,
                uniform,
                floating,
                cmp,
                a,
                b,
                signed,
                combine,
                input,
                ex,
                ..
            } => {
                let value = if floating || ex.is_some() {
                    None
                } else {
                    match cmp {
                        Cmp::False => Some(ScalarExpr::constant(0)),
                        Cmp::True => Some(ScalarExpr::constant(1)),
                        Cmp::Float { .. } => None,
                        _ => {
                            let cmp = match cmp {
                                Cmp::Eq => ScalarCmp::Equal,
                                Cmp::Ne => ScalarCmp::NotEqual,
                                Cmp::Lt => ScalarCmp::Less,
                                Cmp::Le => ScalarCmp::LessEqual,
                                Cmp::Gt => ScalarCmp::Greater,
                                Cmp::Ge => ScalarCmp::GreaterEqual,
                                _ => unreachable!(),
                            };
                            self.operand(a)
                                .zip(self.operand(b))
                                .and_then(|(a, b)| ScalarExpr::compare(cmp, signed, a, b))
                        }
                    }
                };
                let input = self.predicate(input);
                let op = match combine {
                    0 => ScalarOp::And,
                    1 => ScalarOp::Or,
                    _ => ScalarOp::Xor,
                };
                let first = boolean(op, value.clone(), input.clone());
                let second_value = boolean(op, invert(value), input);
                self.pred_write(&mut written, uniform, dest.into(), first);
                self.pred_write(&mut written, uniform, second.into(), second_value);
            }
            // Native PLOP3 has two outputs and can source C from UP while
            // writing P. The single-output decoded form omits that boundary.
            Inst::Plop { .. } => self.native_predicates(w, &mut written),
            Inst::R2p {
                src, mask, byte, ..
            } => {
                let source = self.register(src.into());
                for bit in 0..7 {
                    if mask & (1 << bit) != 0 {
                        let shifted = binary(
                            ScalarOp::Shr,
                            source.clone(),
                            Some(ScalarExpr::constant(byte * 8 + bit)),
                        );
                        self.pred_write(
                            &mut written,
                            false,
                            bit,
                            binary(ScalarOp::And, shifted, Some(ScalarExpr::constant(1))),
                        );
                    }
                }
            }
            Inst::Match { pred, .. } => self.pred_write(&mut written, false, pred.into(), None),
            Inst::Shuffle { .. } | Inst::Vote { .. } => self.native_predicates(w, &mut written),
            Inst::Native { .. } => self.native_predicates(w, &mut written),
            _ => {}
        }
        written
    }

    fn native_predicates(&mut self, w: Word, written: &mut [u8; 2]) {
        let op = w.opcode();
        let uniform = matches!(
            op,
            0x290
                | 0x890
                | 0x291
                | 0x891
                | 0x292
                | 0x892
                | 0x2a4
                | 0x4a4
                | 0x8a4
                | 0x2a5
                | 0x8a5
                | 0x886
                | 0x89c
        );
        match op {
            0x212 | 0x812 | 0xa12 | 0xc12 | 0x292 | 0x892 => {
                let [a, b, c] = self.integer_sources(w, uniform);
                let value = super::native::logic(w.bits(72, 8) as u8, a, b, c).and_then(|value| {
                    ScalarExpr::compare(ScalarCmp::NotEqual, false, value, ScalarExpr::constant(0))
                });
                self.pred_write(written, uniform, w.bits(81, 3), value);
            }
            0x81c | 0x89c => {
                let a = self.predicate_field(w, 87, uniform);
                let b = self.predicate_field(w, 77, uniform);
                let c = self.predicate_field(w, 68, uniform || w.bits(67, 1) != 0);
                let first = lut(
                    (w.bits(64, 3) | (w.bits(72, 5) << 3)) as u8,
                    a.clone(),
                    b.clone(),
                    c.clone(),
                );
                let second = lut(w.bits(16, 8) as u8, a, b, c);
                self.pred_write(written, uniform, w.bits(81, 3), first);
                self.pred_write(written, uniform, w.bits(84, 3), second);
            }
            0x210 | 0x810 | 0xa10 | 0xc10 | 0x290 | 0x890 => {
                self.pred_write(written, uniform, w.bits(81, 3), None);
                self.pred_write(written, uniform, w.bits(84, 3), None);
            }
            0x234 | 0x434 | 0x634 => {
                self.pred_write(written, false, w.bits(81, 3), None);
                self.pred_write(written, false, w.bits(84, 3), None);
            }
            0x211 | 0x811 | 0xa11 | 0xc11 | 0x291 | 0x891 | 0x224 | 0x424 | 0x624 | 0x824
            | 0xa24 | 0xc24 | 0xe24 | 0x225 | 0x625 | 0x825 | 0x227 | 0x827 | 0xa27 | 0x2a4
            | 0x4a4 | 0x8a4 | 0x2a5 | 0x8a5 | 0x806 | 0x886 | 0x589 | 0x989 | 0xf89 | 0x3a1 => {
                self.pred_write(written, uniform, w.bits(81, 3), None)
            }
            0x219 | 0x419 | 0x819 | 0xa19 | 0xc19 | 0x299 | 0x499 | 0x899 | 0xb82 | 0xab9
            | 0xabb | 0x381 | 0x981 | 0x386 | 0x986 | 0xfae | 0x98e | 0x9a8 | 0x3a8 | 0x3a9
            | 0xf8c | 0x38c | 0x38d | 0x387 | 0x983 | 0x987 | 0x388 | 0x984 | 0x988 | 0x83b
            | 0x923 | 0x927 | 0x324 | 0x924 | 0x992 | 0x9ab | 0xb1d | 0x91a | 0x9af | 0x209
            | 0x809 | 0xa09 | 0xc09 | 0x230 | 0x430 | 0x630 | 0x231 | 0x431 | 0x631 | 0x831
            | 0xa31 | 0x232 | 0x832 | 0xa32 | 0x23c | 0x240 | 0x840 | 0x3c2 | 0x3c4 | 0x23a
            | 0xb60 | 0xf60 | 0x361 | 0xb63 | 0xf63 | 0xb69 | 0xf69 | 0x36a | 0xb6c | 0xf6c
            | 0xb66 | 0xf66 | 0x367 | 0xb6f | 0x370 | 0xb97 | 0xb9b | 0x593 | 0x59f => {}
            _ => {
                *written = [0x7f; 2];
                self.predicates.iter_mut().for_each(|bank| bank.fill(None));
            }
        }
    }
}
