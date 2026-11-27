//! Native integer address arithmetic. LEA scales Ra, not its addend; IMAD's
//! wide source field can hold either multiplier or addend, including CB/UR.
use super::*;
use crate::instruction::Word;

impl Gen {
    fn native_address_predicate(&mut self, word: Word, uniform: bool) -> u32 {
        self.guard(Guard {
            slot: word.bits(87, 3) as u8,
            negate: word.bits(90, 1) != 0,
            uniform,
        })
    }
    fn native_address_register(&mut self, register: u32, uniform: bool) -> Result<u32, Error> {
        if uniform && register > 63 {
            return Err(Error::Code);
        }
        Ok(if uniform {
            self.native_uniform(register)
        } else {
            self.reg(register as u8)
        })
    }
    fn native_address_write(&mut self, register: u32, uniform: bool, value: u32) {
        self.write(
            if uniform {
                Dest::Ur(register as u8)
            } else {
                Dest::Reg(register as u8)
            },
            value,
            Guard::always(),
        );
    }
    fn native_address_cbuf(&mut self, word: Word, extra: u32) -> u32 {
        let bank = self.uconst(word.bits(54, 5));
        let byte = self.uconst(word.bits(38, 16) + extra);
        self.native_cbuf(bank, byte, self.native.as_ref().unwrap().site)
    }
    fn native_address_carry(&mut self, target: u32, uniform: bool, value: u32) {
        if target < 7 {
            let pointer = if uniform {
                self.upreds[target as usize]
            } else {
                self.preds[target as usize]
            };
            self.module.store(pointer, value);
        }
    }

    pub(super) fn native_lea(&mut self, word: Word) -> Result<(), Error> {
        let op = word.opcode();
        let uniform = matches!(op, 0x291 | 0x891);
        let immediate = matches!(op, 0x811 | 0x891);
        let high = word.bits(80, 1) != 0;
        let extended = word.bits(74, 1) != 0;
        let target = word.bits(81, 3);
        if word.bits(72, 1) != 0 || (!high && extended) || (high && target != 7) {
            return Err(self.native_mode(word));
        }
        let a = self.native_address_register(word.bits(24, 8), uniform)?;
        let mut b = if immediate {
            self.uconst(word.word(1))
        } else if op == 0xa11 {
            self.native_address_cbuf(word, 0)
        } else {
            self.native_address_register(word.bits(32, 8), uniform || op == 0xc11)?
        };
        let negative = !immediate && word.bits(63, 1) != 0;
        if negative {
            if target != 7 {
                return Err(self.native_mode(word));
            }
            b = spv_binary!(self.module, OpISub, self.uint_ty, self.zero, b);
        }
        let shift = word.bits(75, 5);
        let shifted = if high {
            let upper = if word.bits(73, 1) != 0 {
                if word.bits(64, 8) != if uniform { 63 } else { 255 } {
                    return Err(self.native_mode(word));
                }
                let sign = self.uconst(31);
                let signed = self.bitcast(self.int_ty, a);
                let sign = spv_shift!(
                    self.module,
                    OpShiftRightArithmetic,
                    self.int_ty,
                    signed,
                    sign
                );
                self.bitcast(self.uint_ty, sign)
            } else {
                self.native_address_register(word.bits(64, 8), uniform)?
            };
            if shift == 0 {
                upper
            } else {
                let remaining = self.uconst(32 - shift);
                let lower =
                    spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, a, remaining);
                let shift = self.uconst(shift);
                let upper = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, upper, shift);
                spv_binary!(self.module, OpBitwiseOr, self.uint_ty, upper, lower)
            }
        } else {
            let shift = self.uconst(shift);
            spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, a, shift)
        };
        let (mut value, carry) = if target < 7 {
            let [value, carry] = self.native_add_carry(shifted, b);
            let carry = spv_binary!(self.module, OpINotEqual, self.bool_ty, carry, self.zero);
            (value, carry)
        } else {
            (
                spv_binary!(self.module, OpIAdd, self.uint_ty, shifted, b),
                self.false_id,
            )
        };
        if extended {
            let predicate = self.native_address_predicate(word, uniform);
            let carry = self
                .module
                .select(self.uint_ty, predicate, self.one, self.zero);
            value = spv_binary!(self.module, OpIAdd, self.uint_ty, value, carry);
        }
        self.native_address_write(word.bits(16, 8), uniform, value);
        self.native_address_carry(target, uniform, carry);
        Ok(())
    }

    pub(super) fn native_imad(&mut self, word: Word) -> Result<(), Error> {
        let op = word.opcode();
        let uniform = matches!(op, 0x2a4 | 0x4a4 | 0x8a4 | 0x2a5 | 0x8a5);
        let wide = matches!(op, 0x225 | 0x625 | 0x825 | 0x2a5 | 0x8a5);
        let high = matches!(op, 0x227 | 0x827 | 0xa27);
        let pair = wide || high;
        let extended = word.bits(74, 1) != 0;
        if word.bits(72, 1) != 0
            || word.bits(76, 5) != 0
            || (pair && word.bits(75, 1) != 0)
            || (!pair && word.bits(81, 3) != 7)
        {
            return Err(self.native_mode(word));
        }
        let a = self.native_address_register(word.bits(24, 8), uniform)?;
        let (b, c, c_high) = if uniform {
            let b = if matches!(op, 0x8a4 | 0x8a5) {
                self.uconst(word.word(1))
            } else {
                self.native_address_register(word.bits(if op == 0x4a4 { 64 } else { 32 }, 8), true)?
            };
            let c = if op == 0x4a4 {
                self.uconst(word.word(1))
            } else {
                self.native_address_register(word.bits(64, 8), true)?
            };
            let c_high = if pair {
                let register = word.bits(64, 8);
                if register == 63 {
                    self.zero
                } else {
                    self.native_address_register(register + 1, true)?
                }
            } else {
                self.zero
            };
            (b, c, c_high)
        } else if op == 0x625 {
            let b = self.reg(word.bits(64, 8) as u8);
            let bank = self.uconst(word.bits(54, 5));
            let byte = self.uconst(word.bits(38, 16));
            let (c, high) = self.native_cbuf_pair(bank, byte, self.native.as_ref().unwrap().site);
            (b, c, high)
        } else {
            let b = crate::decode::source(word, 1, false).map_err(|_| self.native_mode(word))?;
            let c = crate::decode::source(word, 2, false).map_err(|_| self.native_mode(word))?;
            let b = self.operand(b, false)?;
            let c = self.operand(c, false)?;
            let high = if pair && word.bits(64, 8) != 255 {
                self.reg((word.bits(64, 8) + 1).min(255) as u8)
            } else {
                self.zero
            };
            (b, c, high)
        };
        let destination = word.bits(16, 8);
        if wide && (destination % 2 != 0 || destination + 1 >= if uniform { 63 } else { 255 }) {
            return Err(self.native_mode(word));
        }
        if pair {
            let signed = word.bits(73, 1) != 0;
            if signed && word.bits(81, 3) != 7 {
                return Err(self.native_mode(word));
            }
            let product = self.native_multiply_words(a, b, signed);
            let carry_out = word.bits(81, 3);
            let carry_live = carry_out < 7;
            // .X adds predicate bits 87-90 as a 0/1 carry-in. WIDE adds it at
            // bit 0 of product + the register-pair addend; the carry-out is
            // bit 64. HI.X adds source 2 to the high half only (madc.hi:
            // hi(a*b) + c + carry-in). The low product word does not
            // participate, and the carry-out is that half's overflow.
            // Splitting the carry-in into a second add drops the first
            // overflow, so a live carry-out is the OR of both carries.
            // 1 + 0xffff_ffff_ffff_ffff + 0 is zero with carry 1.
            let sum_addend = if high && extended {
                [self.zero, c]
            } else {
                [c, c_high]
            };
            let ([mut low, mut high_value], mut carry) =
                self.native_add_words(product, sum_addend, carry_live);
            if extended {
                let predicate = self.native_address_predicate(word, uniform);
                let extra = self
                    .module
                    .select(self.uint_ty, predicate, self.one, self.zero);
                let addend = if high {
                    [self.zero, extra]
                } else {
                    [extra, self.zero]
                };
                let ([next_low, next_high], next_carry) =
                    self.native_add_words([low, high_value], addend, carry_live);
                low = next_low;
                high_value = next_high;
                if carry_live {
                    carry = spv_binary!(self.module, OpLogicalOr, self.bool_ty, carry, next_carry);
                }
            }
            self.native_address_write(destination, uniform, if high { high_value } else { low });
            if wide {
                self.native_address_write(destination + 1, uniform, high_value);
            }
            self.native_address_carry(carry_out, uniform, carry);
        } else {
            let negative = word.bits(75, 1) != 0 || (op == 0xe24 && word.bits(63, 1) != 0);
            let c = if negative {
                if extended {
                    spv_unary!(self.module, OpNot, self.uint_ty, c)
                } else {
                    spv_binary!(self.module, OpISub, self.uint_ty, self.zero, c)
                }
            } else {
                c
            };
            let product = spv_binary!(self.module, OpIMul, self.uint_ty, a, b);
            let mut value = spv_binary!(self.module, OpIAdd, self.uint_ty, product, c);
            if extended {
                let predicate = self.native_address_predicate(word, uniform);
                let carry = self
                    .module
                    .select(self.uint_ty, predicate, self.one, self.zero);
                value = spv_binary!(self.module, OpIAdd, self.uint_ty, value, carry);
            }
            self.native_address_write(destination, uniform, value);
        }
        Ok(())
    }
}
