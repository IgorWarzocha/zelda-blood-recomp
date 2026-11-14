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
            b = self.module.with_id(130, self.uint_ty, &[self.zero, b]);
        }
        let shift = word.bits(75, 5);
        let shifted = if high {
            let upper = if word.bits(73, 1) != 0 {
                if word.bits(64, 8) != if uniform { 63 } else { 255 } {
                    return Err(self.native_mode(word));
                }
                let sign = self.uconst(31);
                let signed = self.bitcast(self.int_ty, a);
                let sign = self.module.with_id(195, self.int_ty, &[signed, sign]);
                self.bitcast(self.uint_ty, sign)
            } else {
                self.native_address_register(word.bits(64, 8), uniform)?
            };
            let pair = self.native_pair(a, upper);
            let shift = self.native_u64(u64::from(shift));
            let ty = self.native.as_ref().unwrap().uint64;
            let value = self.module.with_id(196, ty, &[pair, shift]);
            let shift = self.native_u64(32);
            let value = self.module.with_id(194, ty, &[value, shift]);
            self.module.with_id(113, self.uint_ty, &[value])
        } else {
            let shift = self.uconst(shift);
            self.module.with_id(196, self.uint_ty, &[a, shift])
        };
        let a = self.native_widen(shifted);
        let b = self.native_widen(b);
        let ty = self.native.as_ref().unwrap().uint64;
        let mut sum = self.module.with_id(128, ty, &[a, b]);
        if extended {
            let predicate = self.native_address_predicate(word, uniform);
            let carry = self
                .module
                .with_id(169, self.uint_ty, &[predicate, self.one, self.zero]);
            let carry = self.native_widen(carry);
            sum = self.module.with_id(128, ty, &[sum, carry]);
        }
        let value = self.module.with_id(113, self.uint_ty, &[sum]);
        let threshold = self.native_u64(1u64 << 32);
        let carry = self.module.with_id(174, self.bool_ty, &[sum, threshold]);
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
            || (pair && (extended || word.bits(75, 1) != 0))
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
            let ty = self.native.as_ref().unwrap().uint64;
            let widen = |this: &mut Self, value| {
                if signed {
                    let signed = this.bitcast(this.int_ty, value);
                    let sint64 = this.module.type_int(64, 1);
                    let signed = this.module.with_id(114, sint64, &[signed]);
                    this.bitcast(ty, signed)
                } else {
                    this.native_widen(value)
                }
            };
            let a = widen(self, a);
            let b = widen(self, b);
            let product = self.module.with_id(132, ty, &[a, b]);
            let addend = self.native_pair(c, c_high);
            let sum = self.module.with_id(128, ty, &[product, addend]);
            let carry = self.module.with_id(176, self.bool_ty, &[sum, product]);
            let low = self.module.with_id(113, self.uint_ty, &[sum]);
            let shift = self.native_u64(32);
            let high_value = self.module.with_id(194, ty, &[sum, shift]);
            let high_value = self.module.with_id(113, self.uint_ty, &[high_value]);
            self.native_address_write(destination, uniform, if high { high_value } else { low });
            if wide {
                self.native_address_write(destination + 1, uniform, high_value);
            }
            self.native_address_carry(word.bits(81, 3), uniform, carry);
        } else {
            let negative = word.bits(75, 1) != 0 || (op == 0xe24 && word.bits(63, 1) != 0);
            let c = if negative {
                if extended {
                    self.module.with_id(200, self.uint_ty, &[c])
                } else {
                    self.module.with_id(130, self.uint_ty, &[self.zero, c])
                }
            } else {
                c
            };
            let product = self.module.with_id(132, self.uint_ty, &[a, b]);
            let mut value = self.module.with_id(128, self.uint_ty, &[product, c]);
            if extended {
                let predicate = self.native_address_predicate(word, uniform);
                let carry =
                    self.module
                        .with_id(169, self.uint_ty, &[predicate, self.one, self.zero]);
                value = self.module.with_id(128, self.uint_ty, &[value, carry]);
            }
            self.native_address_write(destination, uniform, value);
        }
        Ok(())
    }
}
