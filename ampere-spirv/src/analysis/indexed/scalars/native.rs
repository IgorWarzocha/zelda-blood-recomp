//! Actual native scalar integer forms and conservative multi-destination clobbers.
use super::*;

pub(super) fn logic(lut: u8, a: Value, b: Value, c: Value) -> Value {
    use ScalarOp::*;
    match lut {
        0 => Some(ScalarExpr::constant(0)),
        255 => Some(ScalarExpr::constant(u32::MAX)),
        0xf0 => a,
        0xcc => b,
        0xaa => c,
        0x0f => binary(Xor, a, Some(ScalarExpr::constant(u32::MAX))),
        0x33 => binary(Xor, b, Some(ScalarExpr::constant(u32::MAX))),
        0x55 => binary(Xor, c, Some(ScalarExpr::constant(u32::MAX))),
        0xc0 => binary(And, a, b),
        0xfc => binary(Or, a, b),
        0x3c => binary(Xor, a, b),
        _ => None,
    }
}

impl State {
    fn cbuf(word: Word) -> Value {
        if word.bits(91, 1) != 0 {
            return None;
        }
        ScalarExpr::cbuf(word.bits(54, 5) as u8, word.bits(38, 16))
    }

    pub(super) fn integer_sources(&self, w: Word, uniform: bool) -> [Value; 3] {
        [
            self.read(w.bits(24, 8), uniform),
            match w.opcode() {
                0x810 | 0x890 | 0x812 | 0x892 => Some(ScalarExpr::constant(w.word(1))),
                0xa10 | 0xa12 => Self::cbuf(w),
                0xc10 | 0xc12 => self.uniform(w.bits(32, 6) as usize),
                _ => self.read(w.bits(32, 8), uniform),
            },
            self.read(w.bits(64, 8), uniform),
        ]
    }

    fn funnel(&self, w: Word, uniform: bool) -> Value {
        let kind = w.bits(73, 2);
        let low = self.read(w.bits(24, 8), uniform);
        let high = if w.opcode() == 0x499 {
            Some(ScalarExpr::constant(w.word(1)))
        } else if uniform {
            self.uniform(w.bits(64, 6) as usize)
        } else {
            self.source(w, 2)
        };
        let mut amount = if w.opcode() == 0x899 {
            Some(ScalarExpr::constant(w.word(1)))
        } else if uniform {
            self.uniform(w.bits(if w.opcode() == 0x499 { 64 } else { 32 }, 6) as usize)
        } else {
            self.source(w, 1)
        };
        if w.bits(75, 1) != 0 {
            amount = binary(
                ScalarOp::And,
                amount,
                Some(ScalarExpr::constant(if kind < 2 { 63 } else { 31 })),
            );
        }
        // A 64-bit funnel can carry one input word into the other for shifts
        // above 31. Those cases need a paired expression, not a U32 alias.
        if kind < 2 && amount.as_ref()?.as_constant().is_none_or(|n| n >= 32) {
            return None;
        }
        let right = w.bits(76, 1) != 0;
        let upper = w.bits(80, 1) != 0;
        if right && upper {
            binary(
                if kind & 1 == 0 {
                    ScalarOp::Sar
                } else {
                    ScalarOp::Shr
                },
                high,
                amount,
            )
        } else if !right && !upper {
            binary(ScalarOp::Shl, low, amount)
        } else if right && high.as_ref().and_then(ScalarExpr::as_constant) == Some(0) {
            binary(ScalarOp::Shr, low, amount)
        } else if !right && low.as_ref().and_then(ScalarExpr::as_constant) == Some(0) {
            binary(ScalarOp::Shl, high, amount)
        } else {
            None
        }
    }

    pub(super) fn native_step(&mut self, index: usize, w: Word) {
        let op = w.opcode();
        let dst = w.bits(16, 8);
        let uniform = matches!(
            op,
            0x290
                | 0x890
                | 0x291
                | 0x891
                | 0x292
                | 0x892
                | 0x299
                | 0x499
                | 0x899
                | 0x2a4
                | 0x4a4
                | 0x8a4
                | 0x3c2
        );
        let destination = if uniform {
            Dest::Ur(dst as u8)
        } else {
            Dest::Reg(dst as u8)
        };
        let value = match op {
            0x210 | 0x810 | 0xa10 | 0xc10 | 0x290 | 0x890 if w.bits(74, 1) == 0 => {
                let [mut a, mut b, mut c] = self.integer_sources(w, uniform);
                if w.bits(72, 1) != 0 {
                    a = negate(a);
                }
                if !matches!(op, 0x810 | 0x890) && w.bits(63, 1) != 0 {
                    b = negate(b);
                }
                if w.bits(75, 1) != 0 {
                    c = negate(c);
                }
                binary(ScalarOp::Add, binary(ScalarOp::Add, a, b), c)
            }
            0x211 | 0x811 | 0xa11 | 0xc11 | 0x291 | 0x891
                if w.bits(80, 1) == 0 && w.bits(74, 1) == 0 && w.bits(72, 1) == 0 =>
            {
                let a = self.read(w.bits(24, 8), uniform);
                let mut b = match op {
                    0x811 | 0x891 => Some(ScalarExpr::constant(w.word(1))),
                    0xa11 => Self::cbuf(w),
                    _ => self.read(w.bits(32, 8), uniform || op == 0xc11),
                };
                if !matches!(op, 0x811 | 0x891) && w.bits(63, 1) != 0 {
                    b = negate(b);
                }
                binary(
                    ScalarOp::Add,
                    binary(ScalarOp::Shl, a, Some(ScalarExpr::constant(w.bits(75, 5)))),
                    b,
                )
            }
            0x224 | 0x424 | 0x624 | 0x824 | 0xa24 | 0xc24 | 0xe24 | 0x2a4 | 0x4a4 | 0x8a4
                if w.bits(74, 1) == 0 =>
            {
                let a = self.read(w.bits(24, 8), uniform);
                let (b, mut c) = if uniform {
                    (
                        if op == 0x8a4 {
                            Some(ScalarExpr::constant(w.word(1)))
                        } else {
                            self.uniform(w.bits(if op == 0x4a4 { 64 } else { 32 }, 8) as usize)
                        },
                        if op == 0x4a4 {
                            Some(ScalarExpr::constant(w.word(1)))
                        } else {
                            self.uniform(w.bits(64, 8) as usize)
                        },
                    )
                } else {
                    (self.source(w, 1), self.source(w, 2))
                };
                if w.bits(75, 1) != 0 || op == 0xe24 && w.bits(63, 1) != 0 {
                    c = negate(c);
                }
                binary(ScalarOp::Add, binary(ScalarOp::Mul, a, b), c)
            }
            0x225 | 0x625 | 0x825 | 0x227 | 0x827 | 0xa27 | 0x2a5 | 0x8a5 => {
                self.wide_product(w);
                return;
            }
            0x212 | 0x812 | 0xa12 | 0xc12 | 0x292 | 0x892 => {
                let [a, b, c] = self.integer_sources(w, uniform);
                logic(w.bits(72, 8) as u8, a, b, c)
            }
            0x219 | 0x419 | 0x819 | 0xa19 | 0xc19 | 0x299 | 0x499 | 0x899 => {
                self.funnel(w, uniform)
            }
            0x3c2 => {
                let repeated = !self.sampled.insert(index);
                self.register(w.bits(24, 8) as usize).and_then(|source| {
                    if source.invocation_invariant() {
                        Some(source)
                    } else if repeated {
                        None
                    } else {
                        u32::try_from(index)
                            .ok()
                            .and_then(|site| ScalarExpr::first_active(site, source))
                    }
                })
            }
            0xb82 | 0xab9 | 0xabb => {
                self.constant_load(w);
                return;
            }
            _ => {
                self.native_clobber(index, w);
                return;
            }
        };
        self.write(destination, value);
    }

    fn wide_product(&mut self, w: Word) {
        let op = w.opcode();
        let uniform = matches!(op, 0x2a5 | 0x8a5);
        let high_only = matches!(op, 0x227 | 0x827 | 0xa27);
        let a = self.read(w.bits(24, 8), uniform);
        let (b, c, high) = if uniform {
            let c = w.bits(64, 8);
            (
                if op == 0x8a5 {
                    Some(ScalarExpr::constant(w.word(1)))
                } else {
                    self.uniform(w.bits(32, 8) as usize)
                },
                self.uniform(c as usize),
                self.uniform(if c == 63 { 63 } else { c as usize + 1 }),
            )
        } else if op == 0x625 {
            (self.register(w.bits(64, 8) as usize), Self::cbuf(w), None)
        } else {
            let c = w.bits(64, 8);
            (
                self.source(w, 1),
                self.source(w, 2),
                self.register(if c == 255 { 255 } else { c as usize + 1 }),
            )
        };
        let zero = |value: &Value| value.as_ref().and_then(ScalarExpr::as_constant) == Some(0);
        let supported = w.bits(73, 1) == 0 && w.bits(74, 1) == 0 && zero(&c) && zero(&high);
        let (low, high) = if supported {
            (
                binary(ScalarOp::Mul, a.clone(), b.clone()),
                binary(ScalarOp::MulHi, a, b),
            )
        } else {
            (None, None)
        };
        let dest = w.bits(16, 8) as u8;
        self.write(
            if uniform {
                Dest::Ur(dest)
            } else {
                Dest::Reg(dest)
            },
            if high_only { high.clone() } else { low },
        );
        if !high_only {
            self.write(
                if uniform {
                    Dest::Ur(dest.saturating_add(1))
                } else {
                    Dest::Reg(dest.saturating_add(1))
                },
                high,
            );
        }
    }

    fn constant_load(&mut self, w: Word) {
        let op = w.opcode();
        let uniform = op != 0xb82;
        let count = if w.bits(73, 3) == 5 { 2 } else { 1 };
        let base = if op == 0xab9 {
            Some(0)
        } else {
            self.read(w.bits(24, 8), uniform)
                .and_then(|e| e.as_constant())
        };
        for part in 0..count {
            let value = if matches!(w.bits(73, 3), 4 | 5) && (uniform || w.bits(78, 2) == 0) {
                base.and_then(|base| {
                    let offset = if uniform {
                        w.bits(38, 16)
                    } else {
                        w.bits(38, 16) as i16 as i32 as u32
                    };
                    let byte = base.wrapping_add(offset).checked_add(part * 4)?;
                    ScalarExpr::cbuf(w.bits(54, 5) as u8, byte)
                })
            } else {
                None
            };
            let register = w.bits(16, 8).saturating_add(part);
            self.write(
                if uniform {
                    Dest::Ur(register.min(255) as u8)
                } else {
                    Dest::Reg(register.min(255) as u8)
                },
                value,
            );
        }
    }

    fn native_clobber(&mut self, index: usize, w: Word) {
        let op = w.opcode();
        let dst = w.bits(16, 8);
        if crate::analysis::image_use(w, index as u32 * 16).is_some() {
            let count = w.bits(72, 4).count_ones() as usize;
            match op {
                0xb9b | 0x59f => {}
                0x593 => self.clear(dst, 1, false),
                0xb97 => self.clear(dst, count as u32, false),
                _ => {
                    for register in crate::texture::destinations(w, count) {
                        self.clear(u32::from(register), 1, false);
                    }
                }
            }
            return;
        }
        match op {
            0x386 | 0x986 | 0x387 | 0x388 | 0x987 | 0x988 | 0x98e | 0xfae | 0x927 | 0x324
            | 0x924 | 0x992 | 0x9ab | 0xb1d | 0x91a | 0x9af | 0x81c | 0x89c | 0xb9b | 0x59f
            | 0x234 | 0x434 | 0x634 => {}
            0x225 | 0x625 | 0x825 | 0x23c => self.clear(dst, 2, false),
            0x2a5 | 0x8a5 => self.clear(dst, 2, true),
            0x381 | 0x981 | 0x983 | 0x984 => self.clear(
                dst,
                match w.bits(73, 3) {
                    5 => 2,
                    6 => 4,
                    _ => 1,
                },
                false,
            ),
            0x83b => self.clear(dst, 1 << w.bits(72, 2), false),
            0x9a8 | 0x3a8 | 0x3a9 | 0xf8c | 0x38c | 0x38d => self.clear(
                dst,
                if matches!(w.bits(73, 3), 2 | 5) { 2 } else { 1 },
                false,
            ),
            0x290 | 0x890 | 0x291 | 0x891 | 0x292 | 0x892 | 0x299 | 0x499 | 0x899 | 0x2a4
            | 0x4a4 | 0x8a4 | 0x3c2 | 0x3c4 | 0x886 => self.clear(dst, 1, true),
            0x210 | 0x810 | 0xa10 | 0xc10 | 0x211 | 0x811 | 0xa11 | 0xc11 | 0x224 | 0x424
            | 0x624 | 0x824 | 0xa24 | 0xc24 | 0xe24 | 0x227 | 0x827 | 0xa27 | 0x212 | 0x812
            | 0xa12 | 0xc12 | 0x219 | 0x419 | 0x819 | 0xa19 | 0xc19 | 0x209 | 0x809 | 0xa09
            | 0xc09 | 0x230 | 0x430 | 0x630 | 0x231 | 0x431 | 0x631 | 0x831 | 0xa31 | 0x232
            | 0x832 | 0xa32 | 0x240 | 0x840 | 0x806 | 0x589 | 0x989 | 0xf89 | 0x23a => {
                self.clear(dst, 1, false)
            }
            // Stage-buffer widths and unmodelled destinations must not leave stale facts.
            _ => {
                self.registers.clear();
                self.uniforms.clear();
                if let Some(sources) = &mut self.image_sources {
                    *sources = Default::default();
                }
            }
        }
    }
}
