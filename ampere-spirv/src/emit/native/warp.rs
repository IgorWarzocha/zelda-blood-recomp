//! NVIDIA 32-lane collectives on native 32- or 64-lane Radeon subgroups.
use super::*;
use crate::instruction::Word;

impl Gen {
    pub(in crate::emit) fn native_lane(&mut self) -> u32 {
        let lane = self.builtin_uint(41);
        let mask = self.uconst(31);
        self.module.with_id(199, self.uint_ty, &[lane, mask])
    }

    pub(in crate::emit) fn native_shuffle(&mut self, value: u32, lane: u32) -> u32 {
        let actual = self.builtin_uint(41);
        let mask = self.uconst(!31);
        let base = self.module.with_id(199, self.uint_ty, &[actual, mask]);
        let mask = self.uconst(31);
        let lane = self.module.with_id(199, self.uint_ty, &[lane, mask]);
        let lane = self.module.with_id(197, self.uint_ty, &[base, lane]);
        let scope = self.uconst(3);
        self.module
            .with_id(345, self.uint_ty, &[scope, value, lane])
    }

    pub(in crate::emit) fn native_ballot(&mut self, condition: u32) -> u32 {
        let scope = self.uconst(3);
        let ballot = self.module.with_id(339, self.vec4u, &[scope, condition]);
        let actual = self.builtin_uint(41);
        let shift = self.uconst(5);
        let warp = self.module.with_id(194, self.uint_ty, &[actual, shift]);
        self.module.with_id(77, self.uint_ty, &[ballot, warp])
    }

    pub(super) fn native_vote(&mut self, word: Word, guard: Guard) -> Result<(), Error> {
        let mode = word.bits(72, 2);
        if mode > 2 || word.word(1) != 0 || word.word(2) & !0x078e_0300 != 0 {
            return Err(self.native_mode(word));
        }
        let flag = self.guard(Guard {
            slot: word.bits(87, 3) as u8,
            negate: word.bits(90, 1) != 0,
            uniform: false,
        });
        let votes = self.native_ballot(flag);
        let active = self.native_ballot(self.true_id);
        let all = self.module.with_id(170, self.bool_ty, &[votes, active]);
        let none = self.module.with_id(170, self.bool_ty, &[votes, self.zero]);
        let predicate = match mode {
            0 => all,
            1 => self.module.with_id(168, self.bool_ty, &[none]),
            _ => self.module.with_id(166, self.bool_ty, &[all, none]),
        };
        let uniform = word.opcode() == 0x886;
        let dest = word.bits(16, 8) as u8;
        self.write(
            if uniform {
                Dest::Ur(dest)
            } else {
                Dest::Reg(dest)
            },
            votes,
            guard,
        );
        let output = word.bits(81, 3) as usize;
        if output != 7 {
            let pointer = if uniform {
                self.upreds[output]
            } else {
                self.preds[output]
            };
            self.store(pointer, predicate);
        }
        Ok(())
    }

    pub(super) fn native_shfl(&mut self, word: Word, guard: Guard) -> Result<(), Error> {
        let lane = self.native_lane();
        let input = self.reg(word.bits(24, 8) as u8);
        let amount = if word.opcode() == 0x589 {
            self.reg(word.bits(32, 8) as u8)
        } else {
            self.uconst(word.bits(53, 5))
        };
        let control = if word.opcode() == 0x989 {
            self.reg(word.bits(64, 8) as u8)
        } else {
            self.uconst(word.bits(40, 13))
        };
        let mask = self.uconst(31);
        let amount = self.module.with_id(199, self.uint_ty, &[amount, mask]);
        let eight = self.uconst(8);
        let segment = self.module.with_id(194, self.uint_ty, &[control, eight]);
        let segment = self.module.with_id(199, self.uint_ty, &[segment, mask]);
        let low = self.module.with_id(199, self.uint_ty, &[lane, segment]);
        let inverse = self.module.with_id(200, self.uint_ty, &[segment]);
        let clamp = self.module.with_id(199, self.uint_ty, &[control, inverse]);
        let clamp = self.module.with_id(199, self.uint_ty, &[clamp, mask]);
        let high = self.module.with_id(197, self.uint_ty, &[low, clamp]);
        let mode = word.bits(58, 2);
        let index = match mode {
            0 => {
                let index = self.module.with_id(199, self.uint_ty, &[amount, inverse]);
                self.module.with_id(197, self.uint_ty, &[low, index])
            }
            1 => self.module.with_id(130, self.uint_ty, &[lane, amount]),
            2 => self.module.with_id(128, self.uint_ty, &[lane, amount]),
            _ => self.module.with_id(198, self.uint_ty, &[lane, amount]),
        };
        let valid = if mode == 1 {
            let no_underflow = self.module.with_id(174, self.bool_ty, &[lane, amount]);
            let in_segment = self.module.with_id(174, self.bool_ty, &[index, low]);
            self.module
                .with_id(167, self.bool_ty, &[no_underflow, in_segment])
        } else {
            self.module.with_id(178, self.bool_ty, &[index, high])
        };
        let index = self
            .module
            .with_id(169, self.uint_ty, &[valid, index, lane]);
        let result = self.native_shuffle(input, index);
        self.write(Dest::Reg(word.bits(16, 8) as u8), result, guard);
        let output = word.bits(81, 3) as usize;
        if output != 7 {
            self.store(self.preds[output], valid);
        }
        Ok(())
    }

    pub(super) fn native_match(&mut self, word: Word) -> Result<(), Error> {
        let active = self.native_ballot(self.true_id);
        let first = self.module.ext(self.int_ty, self.glsl, 73, &[active]);
        let first = self.bitcast(self.uint_ty, first);
        let source = word.bits(24, 8) as u8;
        let mut equal = self.true_id;
        for component in 0..if word.bits(73, 1) != 0 { 2 } else { 1 } {
            let value = self.reg(source + component);
            let other = self.native_shuffle(value, first);
            let same = self.module.with_id(170, self.bool_ty, &[value, other]);
            equal = self.module.with_id(167, self.bool_ty, &[equal, same]);
        }
        let votes = self.native_ballot(equal);
        let all = self.module.with_id(170, self.bool_ty, &[votes, active]);
        let dest = word.bits(81, 3) as usize;
        if dest != 7 {
            self.store(self.preds[dest], all);
        }
        Ok(())
    }

    pub(super) fn native_redux(&mut self, word: Word) -> Result<(), Error> {
        let mode = word.word(2) & !0x200;
        let signed = word.bits(73, 1) != 0;
        let opcode = match mode {
            0xc000 => 349,
            0x10000 => {
                if signed {
                    353
                } else {
                    354
                }
            }
            0x14000 => {
                if signed {
                    356
                } else {
                    357
                }
            }
            0x4000 => 360,
            0x8000 => 361,
            _ => return Err(self.native_mode(word)),
        };
        let value = self.reg(word.bits(24, 8) as u8);
        let value = if signed {
            self.bitcast(self.int_ty, value)
        } else {
            value
        };
        let ty = if signed { self.int_ty } else { self.uint_ty };
        let scope = self.uconst(3);
        let cluster = self.uconst(32);
        let result = self.module.with_id(opcode, ty, &[scope, 3, value, cluster]);
        let result = if signed {
            self.bitcast(self.uint_ty, result)
        } else {
            result
        };
        self.write(Dest::Ur(word.bits(16, 8) as u8), result, Guard::always());
        Ok(())
    }

    pub(super) fn native_r2ur(&mut self, word: Word, guard: Guard) -> Result<(), Error> {
        let enabled = self.guard(guard);
        let participants = self.native_ballot(enabled);
        let first = self.module.ext(self.int_ty, self.glsl, 73, &[participants]);
        let first = self.bitcast(self.uint_ty, first);
        let source = self.reg(word.bits(24, 8) as u8);
        let value = self.native_shuffle(source, first);
        let any = self
            .module
            .with_id(171, self.bool_ty, &[participants, self.zero]);
        let target = word.bits(16, 8) as usize;
        if target < 63 {
            let old = self.module.load(self.uint_ty, self.urs[target]);
            let value = self.module.with_id(169, self.uint_ty, &[any, value, old]);
            self.store(self.urs[target], value);
        }
        Ok(())
    }

    fn native_round_half(&mut self, value: u32) -> u32 {
        let zero = self.fconst(0);
        let pair = self.module.with_id(80, self.vec2, &[value, zero]);
        let packed = self.module.ext(self.uint_ty, self.glsl, 58, &[pair]);
        self.unpack(packed).0
    }

    /// HMMA.1688/.16816.F16 accumulates four values per lane. Each K=8
    /// partial is rounded to half, matching the actual native instruction,
    /// not two independent scalar half FMAs.
    pub(super) fn native_hmma(&mut self, word: Word, guard: Guard) -> Result<(), Error> {
        let dest = word.bits(16, 8) as u8;
        let a = word.bits(24, 8) as u8;
        let b = word.bits(32, 8) as u8;
        let c = word.bits(64, 8) as u8;
        let mode = word.word(2) & !0xff;
        let depth = if mode == 0 { 8 } else { 16 };
        let ac = depth / 4;
        let bc = depth / 8;
        if word.predicate() != 7
            || !matches!(mode, 0 | 0x800)
            || word.word(1) & !0xff != 0
            || word.word(3) & 0xc000_01ff != 0
            || dest % 2 != 0
            || dest > 252
            || a % ac != 0
            || u16::from(a) + u16::from(ac) > 255
            || b % bc != 0
            || u16::from(b) + u16::from(bc) > 255
            || (c != 255 && (c % 2 != 0 || c > 252))
        {
            return Err(self.native_mode(word));
        }
        if self.native.as_ref().unwrap().matrix.is_some() {
            return self.native_cooperative_hmma(word, depth);
        }
        let zero = self.fconst(0);
        let mut accum = [zero; 4];
        for row in 0..2u8 {
            let value = if c == 255 {
                self.zero
            } else {
                self.reg(c + row)
            };
            let pair = self.unpack(value);
            accum[row as usize * 2] = pair.0;
            accum[row as usize * 2 + 1] = pair.1;
        }
        let lane = self.native_lane();
        let three = self.uconst(3);
        let low = self.module.with_id(199, self.uint_ty, &[lane, three]);
        let a_mask = self.uconst(0x1c);
        let a_base = self.module.with_id(199, self.uint_ty, &[lane, a_mask]);
        let b_base = self.module.with_id(196, self.uint_ty, &[low, three]);
        for pair in 0..depth / 2 {
            let pair_lane = self.uconst(u32::from(pair & 3));
            let a_lane = self.module.with_id(128, self.uint_ty, &[a_base, pair_lane]);
            let b_lane = self.module.with_id(128, self.uint_ty, &[b_base, pair_lane]);
            for row in 0..2u8 {
                let packed = self.reg(a + if pair >= 4 { 2 } else { 0 } + row);
                let packed = self.native_shuffle(packed, a_lane);
                let av = self.unpack(packed);
                for col in 0..2u8 {
                    let col_lane = self.uconst(u32::from(col) * 4);
                    let from = self.module.with_id(128, self.uint_ty, &[b_lane, col_lane]);
                    let packed = self.reg(b + pair / 4);
                    let packed = self.native_shuffle(packed, from);
                    let bv = self.unpack(packed);
                    let target = row as usize * 2 + col as usize;
                    for (left, right) in [(av.0, bv.0), (av.1, bv.1)] {
                        accum[target] = self.module.ext(
                            self.float_ty,
                            self.glsl,
                            50,
                            &[left, right, accum[target]],
                        );
                    }
                }
            }
            if pair & 3 == 3 {
                for value in &mut accum {
                    *value = self.native_round_half(*value);
                }
            }
        }
        for row in 0..2u8 {
            let pair = self.module.with_id(
                80,
                self.vec2,
                &accum[row as usize * 2..row as usize * 2 + 2],
            );
            let packed = self.module.ext(self.uint_ty, self.glsl, 58, &[pair]);
            self.write(Dest::Reg(dest + row), packed, guard);
        }
        Ok(())
    }

    fn native_half_lane(
        &mut self,
        packed: u32,
        swizzle: u32,
        lane: usize,
        absolute: bool,
        negate: bool,
    ) -> u32 {
        let mut value = if swizzle == 1 {
            self.bitcast(self.float_ty, packed)
        } else {
            let pair = self.unpack(packed);
            if swizzle == 3 || (swizzle == 0 && lane == 1) {
                pair.1
            } else {
                pair.0
            }
        };
        if absolute {
            value = self.module.ext(self.float_ty, self.glsl, 4, &[value]);
        }
        if negate {
            value = self.module.fneg(self.float_ty, value);
        }
        value
    }

    pub(super) fn native_half_minmax(&mut self, word: Word, guard: Guard) -> Result<(), Error> {
        if word.bits(76, 11) != 0 || word.bits(91, 1) != 0 {
            return Err(self.native_mode(word));
        }
        let a = self.reg(word.bits(24, 8) as u8);
        let immediate = word.opcode() == 0x840;
        let b = if immediate {
            self.uconst(word.word(1))
        } else {
            self.reg(word.bits(32, 8) as u8)
        };
        let condition = self.guard(Guard {
            slot: word.bits(87, 3) as u8,
            negate: word.bits(90, 1) != 0,
            uniform: false,
        });
        let mut output = Vec::new();
        for lane in 0..2 {
            let left = self.native_half_lane(
                a,
                word.bits(74, 2),
                lane,
                word.bits(73, 1) != 0,
                word.bits(72, 1) != 0,
            );
            let right = self.native_half_lane(
                b,
                if immediate { 0 } else { word.bits(60, 2) },
                lane,
                !immediate && word.bits(62, 1) != 0,
                !immediate && word.bits(63, 1) != 0,
            );
            let min = self
                .module
                .ext(self.float_ty, self.glsl, 79, &[left, right]);
            let max = self
                .module
                .ext(self.float_ty, self.glsl, 80, &[left, right]);
            output.push(
                self.module
                    .with_id(169, self.float_ty, &[condition, min, max]),
            );
        }
        let pair = self.module.with_id(80, self.vec2, &output);
        let packed = self.module.ext(self.uint_ty, self.glsl, 58, &[pair]);
        self.write(Dest::Reg(word.bits(16, 8) as u8), packed, guard);
        Ok(())
    }
}
