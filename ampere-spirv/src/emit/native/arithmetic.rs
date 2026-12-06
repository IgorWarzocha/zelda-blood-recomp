//! Native carry predicates and uniform predicate banks are architectural state.
use super::*;
use crate::instruction::Word;
use rspirv2::operand::IdRef;

impl Gen {
    pub(super) fn native_float_minmax(&mut self, word: Word) -> Result<(), Error> {
        if word.bits(74, 6) != 0 || word.bits(82, 5) != 0 {
            return Err(self.native_mode(word));
        }
        let a = crate::decode::source(word, 0, true).map_err(|_| self.native_mode(word))?;
        let b = crate::decode::source(word, 1, true).map_err(|_| self.native_mode(word))?;
        let mut a = self.foperand(a)?;
        let mut b = self.foperand(b)?;
        if word.bits(80, 1) != 0 && !self.uses_declared_flush() {
            a = self.flush_f32(a);
            b = self.flush_f32(b);
        }
        // NMin/NMax select the number when exactly one source is NaN.
        let pred_slot = word.bits(87, 3);
        let pred_neg = word.bits(90, 1) != 0;
        let value = if pred_slot == 7 && !pred_neg {
            self.module.ext(self.float_ty, self.glsl, 79, &[a, b])
        } else if pred_slot == 7 && pred_neg {
            self.module.ext(self.float_ty, self.glsl, 80, &[a, b])
        } else {
            let min = self.module.ext(self.float_ty, self.glsl, 79, &[a, b]);
            let max = self.module.ext(self.float_ty, self.glsl, 80, &[a, b]);
            let predicate = self.native_predicate_field(word, 87, false);
            self.module.select(self.float_ty, predicate, min, max)
        };
        let mut value = self.bitcast(self.uint_ty, value);
        if word.bits(81, 1) != 0 {
            let anan = spv_result!(self.module, OpIsNan, self.bool_ty, x: IdRef::from(a));
            let bnan = spv_result!(self.module, OpIsNan, self.bool_ty, x: IdRef::from(b));
            let unordered = spv_binary!(self.module, OpLogicalOr, self.bool_ty, anan, bnan);
            let canonical = self.uconst(0x7fffffff);
            value = self
                .module
                .select(self.uint_ty, unordered, canonical, value);
        }
        self.write(Dest::Reg(word.bits(16, 8) as u8), value, Guard::always());
        Ok(())
    }

    pub(super) fn native_funnel_shift(&mut self, word: Word) -> Result<(), Error> {
        let kind = word.bits(73, 2);
        let uniform = matches!(word.opcode(), 0x899 | 0x299 | 0x499);
        if word.bits(77, 3) != 0 {
            return Err(self.native_mode(word));
        }
        let low = if uniform {
            self.native_uniform(word.bits(24, 6))
        } else {
            self.reg(word.bits(24, 8) as u8)
        };
        let high = if word.opcode() == 0x499 {
            self.uconst(word.word(1))
        } else if uniform {
            self.native_uniform(word.bits(64, 6))
        } else {
            let source =
                crate::decode::source(word, 2, false).map_err(|_| self.native_mode(word))?;
            self.operand(source, false)?
        };
        let mut amount = if word.opcode() == 0x899 {
            self.uconst(word.word(1))
        } else if uniform {
            self.native_uniform(word.bits(if word.opcode() == 0x499 { 64 } else { 32 }, 6))
        } else {
            let source =
                crate::decode::source(word, 1, false).map_err(|_| self.native_mode(word))?;
            self.operand(source, false)?
        };
        let width = if kind < 2 { 64 } else { 32 };
        let signed = kind & 1 == 0;
        let wrap = word.bits(75, 1) != 0;
        let right = word.bits(76, 1) != 0;
        let hi_out = word.bits(80, 1) != 0;
        let dest = if uniform {
            Dest::Ur(word.bits(16, 6) as u8)
        } else {
            Dest::Reg(word.bits(16, 8) as u8)
        };

        // Pure 32-bit lowering for literal-amount funnel shifts (100% of observed
        // SHF instructions) and single-word dynamic shifts, avoiding half-rate
        // 64-bit shifts and u64 pack/unpack overhead.
        if let Some(raw_amt) = self.uint_literal(amount) {
            let n = if wrap {
                raw_amt & (width - 1)
            } else {
                raw_amt.min(width)
            };
            let fill_hi = |g: &mut Self| -> u32 {
                if signed {
                    let s31 = g.uconst(31);
                    let s = g.bitcast(g.int_ty, high);
                    let r = spv_shift!(g.module, OpShiftRightArithmetic, g.int_ty, s, s31);
                    g.bitcast(g.uint_ty, r)
                } else {
                    g.zero
                }
            };
            let shr32 = |g: &mut Self, v: u32, s: u32| -> u32 {
                let sc = g.uconst(s);
                if signed {
                    let si = g.bitcast(g.int_ty, v);
                    let r = spv_shift!(g.module, OpShiftRightArithmetic, g.int_ty, si, sc);
                    g.bitcast(g.uint_ty, r)
                } else {
                    spv_shift!(g.module, OpShiftRightLogical, g.uint_ty, v, sc)
                }
            };
            let value = if !right {
                if !hi_out {
                    if n == 0 {
                        low
                    } else if n >= 32 {
                        self.zero
                    } else {
                        let sc = self.uconst(n);
                        spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, low, sc)
                    }
                } else if n == 0 {
                    high
                } else if n == 32 {
                    low
                } else if n >= 64 {
                    self.zero
                } else if n < 32 {
                    if self.uint_literal(low) == Some(0) {
                        let sc = self.uconst(n);
                        spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, high, sc)
                    } else if self.uint_literal(high) == Some(0) {
                        let sc = self.uconst(32 - n);
                        spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, low, sc)
                    } else {
                        let s_hi = self.uconst(n);
                        let s_lo = self.uconst(32 - n);
                        let p_hi =
                            spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, high, s_hi);
                        let p_lo =
                            spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, low, s_lo);
                        spv_binary!(self.module, OpBitwiseOr, self.uint_ty, p_hi, p_lo)
                    }
                } else {
                    let sc = self.uconst(n - 32);
                    spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, low, sc)
                }
            } else if hi_out {
                if n == 0 {
                    high
                } else if n >= 32 {
                    fill_hi(self)
                } else {
                    shr32(self, high, n)
                }
            } else if n == 0 {
                low
            } else if n == 32 {
                high
            } else if n >= 64 {
                fill_hi(self)
            } else if n < 32 {
                if self.uint_literal(high) == Some(0) {
                    let sc = self.uconst(n);
                    spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, low, sc)
                } else if self.uint_literal(low) == Some(0) {
                    let sc = self.uconst(32 - n);
                    spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, high, sc)
                } else {
                    let s_hi = self.uconst(32 - n);
                    let s_lo = self.uconst(n);
                    let p_hi =
                        spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, high, s_hi);
                    let p_lo =
                        spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, low, s_lo);
                    spv_binary!(self.module, OpBitwiseOr, self.uint_ty, p_hi, p_lo)
                }
            } else {
                shr32(self, high, n - 32)
            };
            self.write(dest, value, Guard::always());
            return Ok(());
        }

        if wrap {
            let mask = self.uconst(width - 1);
            amount = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, amount, mask);
        } else {
            let limit = self.uconst(width);
            amount = self
                .module
                .ext(self.uint_ty, self.glsl, 38, &[amount, limit]);
        }
        if (!right && !hi_out) || (right && hi_out) {
            let lim31 = self.uconst(31);
            let lim32 = self.uconst(32);
            let bounded = self
                .module
                .ext(self.uint_ty, self.glsl, 38, &[amount, lim31]);
            let shifted = if !right {
                spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, low, bounded)
            } else if signed {
                let s = self.bitcast(self.int_ty, high);
                let r = spv_shift!(self.module, OpShiftRightArithmetic, self.int_ty, s, bounded);
                self.bitcast(self.uint_ty, r)
            } else {
                spv_shift!(
                    self.module,
                    OpShiftRightLogical,
                    self.uint_ty,
                    high,
                    bounded
                )
            };
            let at_limit = spv_binary!(
                self.module,
                OpUGreaterThanEqual,
                self.bool_ty,
                amount,
                lim32
            );
            let fill = if right && signed {
                let s = self.bitcast(self.int_ty, high);
                let r = spv_shift!(self.module, OpShiftRightArithmetic, self.int_ty, s, lim31);
                self.bitcast(self.uint_ty, r)
            } else {
                self.zero
            };
            let value = self.module.select(self.uint_ty, at_limit, fill, shifted);
            self.write(dest, value, Guard::always());
            return Ok(());
        }
        // SPIR-V shifts by the operand width are undefined. Compute with a
        // bounded shift, then explicitly select NVIDIA's clamped result.
        let limit = self.uconst(63);
        let bounded = self
            .module
            .ext(self.uint_ty, self.glsl, 38, &[amount, limit]);
        let bounded = self.native_widen(bounded);
        let pair = self.native_pair(low, high);
        let uint64 = self.native.as_ref().unwrap().uint64;
        let mut shifted = if right && signed {
            let signed = self.module.type_int(64, 1);
            let value = self.bitcast(signed, pair);
            let value = spv_shift!(self.module, OpShiftRightArithmetic, signed, value, bounded);
            self.bitcast(uint64, value)
        } else {
            if right {
                spv_shift!(self.module, OpShiftRightLogical, uint64, pair, bounded)
            } else {
                spv_shift!(self.module, OpShiftLeftLogical, uint64, pair, bounded)
            }
        };
        let limit = self.uconst(64);
        let at_limit = spv_binary!(
            self.module,
            OpUGreaterThanEqual,
            self.bool_ty,
            amount,
            limit
        );
        let zero = self.native_u64(0);
        let fill = if right && signed {
            let sign = self.uconst(31);
            let signed = self.bitcast(self.int_ty, high);
            let sign = spv_shift!(
                self.module,
                OpShiftRightArithmetic,
                self.int_ty,
                signed,
                sign
            );
            let signed64 = self.module.type_int(64, 1);
            let sign =
                spv_result!(self.module, OpSConvert, signed64, signed_value: IdRef::from(sign));
            self.bitcast(uint64, sign)
        } else {
            zero
        };
        shifted = self.module.select(uint64, at_limit, fill, shifted);
        if hi_out {
            let shift = self.native_u64(32);
            shifted = spv_shift!(self.module, OpShiftRightLogical, uint64, shifted, shift);
        }
        let value = spv_result!(self.module, OpUConvert, self.uint_ty, unsigned_value: IdRef::from(shifted));
        self.write(dest, value, Guard::always());
        Ok(())
    }

    fn native_integer_sources(&mut self, word: Word, uniform: bool) -> Result<[u32; 3], Error> {
        if (uniform && (word.bits(24, 8) > 63 || word.bits(64, 8) > 63))
            || (matches!(word.opcode(), 0x290 | 0x292 | 0xc10 | 0xc12) && word.bits(32, 8) > 63)
        {
            return Err(self.native_mode(word));
        }
        let a = if uniform {
            self.native_uniform(word.bits(24, 6))
        } else {
            self.reg(word.bits(24, 8) as u8)
        };
        let c = if uniform {
            self.native_uniform(word.bits(64, 6))
        } else {
            self.reg(word.bits(64, 8) as u8)
        };
        let b = match word.opcode() {
            0x810 | 0x890 | 0x812 | 0x892 => self.uconst(word.word(1)),
            0xa10 | 0xa12 => {
                if word.bits(91, 1) != 0 {
                    return Err(self.native_mode(word));
                }
                let bank = self.uconst(word.bits(54, 5));
                let byte = self.uconst(word.bits(38, 16));
                self.native_cbuf(bank, byte, self.native.as_ref().unwrap().site)
            }
            0xc10 | 0xc12 => self.native_uniform(word.bits(32, 6)),
            _ if uniform => self.native_uniform(word.bits(32, 6)),
            _ => self.reg(word.bits(32, 8) as u8),
        };
        Ok([a, b, c])
    }

    fn native_predicate_field(&mut self, word: Word, bit: u32, uniform: bool) -> u32 {
        self.guard(Guard {
            slot: word.bits(bit, 3) as u8,
            negate: word.bits(bit + 3, 1) != 0,
            uniform,
        })
    }

    pub(super) fn native_iadd3(&mut self, word: Word) -> Result<(), Error> {
        let uniform = matches!(word.opcode(), 0x290 | 0x890);
        if word.bits(73, 1) != 0 || word.bits(76, 1) != 0 {
            return Err(self.native_mode(word));
        }
        let extended = word.bits(74, 1) != 0;
        let immediate = matches!(word.opcode(), 0x810 | 0x890);
        let sources = self.native_integer_sources(word, uniform)?;
        let negations = [
            word.bits(72, 1) != 0,
            !immediate && word.bits(63, 1) != 0,
            word.bits(75, 1) != 0,
        ];
        // Track the exact number of 32-bit overflows when either carry is live.
        // The two outputs distinguish a carry of one from a carry of two or more.
        let carry_live = word.bits(81, 3) < 7 || word.bits(84, 3) < 7;
        let add = |this: &mut Self, sum: u32, source: u32, carries: &mut u32| {
            if carry_live {
                let [value, carry] = this.native_add_carry(sum, source);
                *carries = spv_binary!(this.module, OpIAdd, this.uint_ty, *carries, carry);
                value
            } else {
                spv_binary!(this.module, OpIAdd, this.uint_ty, sum, source)
            }
        };
        let mut sum = None;
        let mut carry_count = self.zero;
        let mut correction = 0;
        for (source, negate) in sources.into_iter().zip(negations) {
            let source = if negate {
                correction += u32::from(!extended);
                if self.uint_literal(source) == Some(0) {
                    self.uconst(u32::MAX)
                } else {
                    spv_unary!(self.module, OpNot, self.uint_ty, source)
                }
            } else {
                source
            };
            if self.uint_literal(source) == Some(0) {
                continue;
            }
            sum = Some(match sum {
                Some(sum) => add(self, sum, source, &mut carry_count),
                None => source,
            });
        }
        let mut sum = sum.unwrap_or(self.zero);
        if extended {
            for bit in [87, 77] {
                let predicate = self.native_predicate_field(word, bit, uniform);
                if predicate == self.false_id {
                    continue;
                }
                let carry = if predicate == self.true_id {
                    self.one
                } else {
                    self.module
                        .select(self.uint_ty, predicate, self.one, self.zero)
                };
                sum = add(self, sum, carry, &mut carry_count);
            }
        } else if correction != 0 {
            let correction = self.uconst(correction);
            sum = add(self, sum, correction, &mut carry_count);
        }
        // Snapshot all source predicates before writing either output.
        let carries = if carry_live {
            let two = self.uconst(2);
            [
                spv_binary!(
                    self.module,
                    OpUGreaterThanEqual,
                    self.bool_ty,
                    carry_count,
                    self.one
                ),
                spv_binary!(
                    self.module,
                    OpUGreaterThanEqual,
                    self.bool_ty,
                    carry_count,
                    two
                ),
            ]
        } else {
            [self.false_id; 2]
        };
        self.write(
            if uniform {
                Dest::Ur(word.bits(16, 6) as u8)
            } else {
                Dest::Reg(word.bits(16, 8) as u8)
            },
            sum,
            Guard::always(),
        );
        for (bit, value) in [81, 84].into_iter().zip(carries) {
            let target = word.bits(bit, 3) as usize;
            if target < 7 {
                let pointer = if uniform {
                    self.upreds[target]
                } else {
                    self.preds[target]
                };
                self.module.store(pointer, value);
            }
        }
        Ok(())
    }

    pub(super) fn native_lop3(&mut self, word: Word) -> Result<(), Error> {
        let uniform = matches!(word.opcode(), 0x292 | 0x892);
        if word.bits(80, 1) != 0 || word.bits(87, 4) != 15 {
            return Err(self.native_mode(word));
        }
        let [a, b, c] = self.native_integer_sources(word, uniform)?;
        let value = self.logic3([a, b, c], word.bits(72, 8) as u8, false);
        self.write(
            if uniform {
                Dest::Ur(word.bits(16, 6) as u8)
            } else {
                Dest::Reg(word.bits(16, 8) as u8)
            },
            value,
            Guard::always(),
        );
        let target = word.bits(81, 3) as usize;
        if target < 7 {
            let flag = spv_binary!(self.module, OpINotEqual, self.bool_ty, value, self.zero);
            let pointer = if uniform {
                self.upreds[target]
            } else {
                self.preds[target]
            };
            self.module.store(pointer, flag);
        }
        Ok(())
    }

    pub(super) fn native_plop3(&mut self, word: Word) -> Result<(), Error> {
        let uniform = word.opcode() == 0x89c;
        // Both outputs read the same original predicate tuple even when a
        // destination aliases an input of the other output.
        let inputs = [87, 77, 68].map(|bit| {
            self.native_predicate_field(word, bit, uniform || (bit == 68 && word.bits(67, 1) != 0))
        });
        let first = word.bits(64, 3) | (word.bits(72, 5) << 3);
        for (target_bit, table) in [(81, first), (84, word.bits(16, 8))] {
            let target = word.bits(target_bit, 3) as usize;
            if target == 7 {
                continue;
            }
            let value = self.logic3(inputs, table as u8, true);
            let pointer = if uniform {
                self.upreds[target]
            } else {
                self.preds[target]
            };
            self.module.store(pointer, value);
        }
        Ok(())
    }
}
