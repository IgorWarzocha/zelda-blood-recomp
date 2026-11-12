//! Native carry predicates and uniform predicate banks are architectural state.
use super::*;
use crate::instruction::Word;

impl Gen {
    pub(super) fn native_float_minmax(&mut self, word: Word) -> Result<(), Error> {
        if word.bits(74, 6) != 0 || word.bits(82, 5) != 0 {
            return Err(self.native_mode(word));
        }
        let a = crate::decode::source(word, 0, true).map_err(|_| self.native_mode(word))?;
        let b = crate::decode::source(word, 1, true).map_err(|_| self.native_mode(word))?;
        let mut a = self.operand(a, true)?;
        let mut b = self.operand(b, true)?;
        if word.bits(80, 1) != 0 {
            a = self.native_flush_float(a);
            b = self.native_flush_float(b);
        }
        let a = self.bitcast(self.float_ty, a);
        let b = self.bitcast(self.float_ty, b);
        // NMin/NMax select the number when exactly one source is NaN.
        let min = self.module.ext(self.float_ty, self.glsl, 79, &[a, b]);
        let max = self.module.ext(self.float_ty, self.glsl, 80, &[a, b]);
        let predicate = self.native_predicate_field(word, 87, false);
        let value = self
            .module
            .with_id(169, self.float_ty, &[predicate, min, max]);
        let mut value = self.bitcast(self.uint_ty, value);
        if word.bits(81, 1) != 0 {
            let anan = self.module.with_id(156, self.bool_ty, &[a]);
            let bnan = self.module.with_id(156, self.bool_ty, &[b]);
            let unordered = self.module.with_id(166, self.bool_ty, &[anan, bnan]);
            let canonical = self.uconst(0x7fffffff);
            value = self
                .module
                .with_id(169, self.uint_ty, &[unordered, canonical, value]);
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
        if word.bits(75, 1) != 0 {
            let mask = self.uconst(width - 1);
            amount = self.module.with_id(199, self.uint_ty, &[amount, mask]);
        } else {
            let limit = self.uconst(width);
            amount = self
                .module
                .ext(self.uint_ty, self.glsl, 38, &[amount, limit]);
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
        let right = word.bits(76, 1) != 0;
        let mut shifted = if right && signed {
            let signed = self.module.type_int(64, 1);
            let value = self.bitcast(signed, pair);
            let value = self.module.with_id(195, signed, &[value, bounded]);
            self.bitcast(uint64, value)
        } else {
            self.module
                .with_id(if right { 194 } else { 196 }, uint64, &[pair, bounded])
        };
        let limit = self.uconst(64);
        let at_limit = self.module.with_id(174, self.bool_ty, &[amount, limit]);
        let zero = self.native_u64(0);
        let fill = if right && signed {
            let sign = self.uconst(31);
            let signed = self.bitcast(self.int_ty, high);
            let sign = self.module.with_id(195, self.int_ty, &[signed, sign]);
            let signed64 = self.module.type_int(64, 1);
            let sign = self.module.with_id(114, signed64, &[sign]);
            self.bitcast(uint64, sign)
        } else {
            zero
        };
        shifted = self.module.with_id(169, uint64, &[at_limit, fill, shifted]);
        if word.bits(80, 1) != 0 {
            let shift = self.native_u64(32);
            shifted = self.module.with_id(194, uint64, &[shifted, shift]);
        }
        let value = self.module.with_id(113, self.uint_ty, &[shifted]);
        self.write(
            if uniform {
                Dest::Ur(word.bits(16, 6) as u8)
            } else {
                Dest::Reg(word.bits(16, 8) as u8)
            },
            value,
            Guard::always(),
        );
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
        let ty = self.native.as_ref().unwrap().uint64;
        let mut sum = self.native_u64(0);
        let mut correction = 0;
        for (source, negate) in sources.into_iter().zip(negations) {
            let source = if negate {
                correction += u32::from(!extended);
                self.module.with_id(200, self.uint_ty, &[source])
            } else {
                source
            };
            let source = self.native_widen(source);
            sum = self.module.with_id(128, ty, &[sum, source]);
        }
        if extended {
            for bit in [87, 77] {
                let predicate = self.native_predicate_field(word, bit, uniform);
                let carry =
                    self.module
                        .with_id(169, self.uint_ty, &[predicate, self.one, self.zero]);
                let carry = self.native_widen(carry);
                sum = self.module.with_id(128, ty, &[sum, carry]);
            }
        } else {
            let correction = self.native_u64(u64::from(correction));
            sum = self.module.with_id(128, ty, &[sum, correction]);
        }
        let value = self.module.with_id(113, self.uint_ty, &[sum]);
        let shift = self.native_u64(32);
        let carry = self.module.with_id(194, ty, &[sum, shift]);
        // Compute both outputs before writing either (an input can alias one).
        let one = self.native_u64(1);
        let two = self.native_u64(2);
        let first = self.module.with_id(174, self.bool_ty, &[carry, one]);
        let second = self.module.with_id(174, self.bool_ty, &[carry, two]);
        self.write(
            if uniform {
                Dest::Ur(word.bits(16, 6) as u8)
            } else {
                Dest::Reg(word.bits(16, 8) as u8)
            },
            value,
            Guard::always(),
        );
        for (bit, value) in [(81, first), (84, second)] {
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
        let lut = word.bits(72, 8);
        let ones = self.uconst(u32::MAX);
        let mut value = self.zero;
        for entry in 0..8 {
            if lut & (1 << entry) == 0 {
                continue;
            }
            let mut term = self.mask(ones, a, entry & 4 != 0);
            term = self.mask(term, b, entry & 2 != 0);
            term = self.mask(term, c, entry & 1 != 0);
            value = self.module.with_id(197, self.uint_ty, &[value, term]);
        }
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
            let flag = self.module.with_id(171, self.bool_ty, &[value, self.zero]);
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
        let mut index = self.zero;
        for (bit, shift) in [(87, 2), (77, 1), (68, 0)] {
            let flag = self.native_predicate_field(
                word,
                bit,
                uniform || (bit == 68 && word.bits(67, 1) != 0),
            );
            let value = self
                .module
                .with_id(169, self.uint_ty, &[flag, self.one, self.zero]);
            let shift = self.uconst(shift);
            let value = self.module.with_id(196, self.uint_ty, &[value, shift]);
            index = self.module.with_id(197, self.uint_ty, &[index, value]);
        }
        let first = word.bits(64, 3) | (word.bits(72, 5) << 3);
        for (target_bit, table) in [(81, first), (84, word.bits(16, 8))] {
            let target = word.bits(target_bit, 3) as usize;
            if target == 7 {
                continue;
            }
            let table = self.uconst(table);
            let value = self.module.with_id(194, self.uint_ty, &[table, index]);
            let value = self.module.with_id(199, self.uint_ty, &[value, self.one]);
            let value = self.module.with_id(171, self.bool_ty, &[value, self.zero]);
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
