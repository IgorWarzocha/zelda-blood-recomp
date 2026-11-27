//! NVIDIA 32-lane collectives on native 32- or 64-lane Radeon subgroups.
use super::*;
use crate::instruction::Word;
use rspirv2::core::operands::GroupOperation;
use rspirv2::operand::{IdRef, IdScope};

impl Gen {
    fn native_warp32(&self) -> bool {
        self.native.as_ref().is_some_and(|native| native.warp32)
    }

    pub(in crate::emit) fn native_lane(&mut self) -> u32 {
        let lane = self.builtin_uint(41);
        if self.native_warp32() {
            return lane;
        }
        let mask = self.uconst(31);
        spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, lane, mask)
    }

    pub(in crate::emit) fn native_shuffle(&mut self, value: u32, lane: u32) -> u32 {
        let lane = self.native_shuffle_index(lane);
        self.native_shuffle_absolute(value, lane)
    }

    fn native_shuffle_index(&mut self, lane: u32) -> u32 {
        let mask = self.uconst(31);
        let lane = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, lane, mask);
        if self.native_warp32() {
            lane
        } else {
            let actual = self.builtin_uint(41);
            let mask = self.uconst(!31);
            let base = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, actual, mask);
            spv_binary!(self.module, OpBitwiseOr, self.uint_ty, base, lane)
        }
    }

    fn native_shuffle_absolute(&mut self, value: u32, lane: u32) -> u32 {
        let scope = self.uconst(3);
        spv_result!(self.module, OpGroupNonUniformShuffle, self.uint_ty, execution: IdScope::from(scope), value: IdRef::from(value), invocation_id: IdRef::from(lane))
    }

    pub(in crate::emit) fn native_ballot(&mut self, condition: u32) -> u32 {
        let scope = self.uconst(3);
        let ballot = spv_result!(self.module, OpGroupNonUniformBallot, self.vec4u, execution: IdScope::from(scope), predicate: IdRef::from(condition));
        if self.native_warp32() {
            return self.module.extract(self.uint_ty, ballot, 0);
        }
        let actual = self.builtin_uint(41);
        let shift = self.uconst(5);
        let warp = spv_shift!(
            self.module,
            OpShiftRightLogical,
            self.uint_ty,
            actual,
            shift
        );
        spv_result!(self.module, OpVectorExtractDynamic, self.uint_ty, vector: IdRef::from(ballot), index: IdRef::from(warp))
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
        let uniform = word.opcode() == 0x886;
        let dest = word.bits(16, 8) as u8;
        let output = word.bits(81, 3) as usize;
        let votes = if dest < if uniform { 63 } else { 255 } || !self.native_warp32() {
            self.native_ballot(flag)
        } else {
            self.zero
        };
        self.write(
            if uniform {
                Dest::Ur(dest)
            } else {
                Dest::Reg(dest)
            },
            votes,
            guard,
        );
        if output != 7 {
            let predicate = if self.native_warp32() {
                let scope = self.uconst(3);
                match mode {
                    0 => {
                        spv_result!(self.module, OpGroupNonUniformAll, self.bool_ty, execution: IdScope::from(scope), predicate: IdRef::from(flag))
                    }
                    1 => {
                        spv_result!(self.module, OpGroupNonUniformAny, self.bool_ty, execution: IdScope::from(scope), predicate: IdRef::from(flag))
                    }
                    _ => {
                        spv_result!(self.module, OpGroupNonUniformAllEqual, self.bool_ty, execution: IdScope::from(scope), value: IdRef::from(flag))
                    }
                }
            } else {
                let active = self.native_ballot(self.true_id);
                let all = spv_binary!(self.module, OpIEqual, self.bool_ty, votes, active);
                let none = spv_binary!(self.module, OpIEqual, self.bool_ty, votes, self.zero);
                match mode {
                    0 => all,
                    1 => spv_unary!(self.module, OpLogicalNot, self.bool_ty, none),
                    _ => spv_binary!(self.module, OpLogicalOr, self.bool_ty, all, none),
                }
            };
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
        let input = self.reg(word.bits(24, 8) as u8);
        let output = word.bits(81, 3) as usize;
        if word.opcode() == 0xf89 && word.bits(58, 2) == 3 {
            let control = word.bits(40, 13);
            let segment = (control >> 8) & 31;
            let within = 31 ^ segment;
            let mask = word.bits(53, 5);
            // An immediate XOR confined to the segment always passes a
            // full-segment clamp. This includes the quad X/Y exchanges and
            // cannot cross a guest warp on wave64. Keep the shuffle execution
            // scope (QuadSwap would permit additional fragment helpers).
            if mask & segment == 0 && control & within == within {
                let scope = self.uconst(3);
                let mask = self.uconst(mask);
                let result = spv_result!(self.module, OpGroupNonUniformShuffleXor, self.uint_ty, execution: IdScope::from(scope), value: IdRef::from(input), mask: IdRef::from(mask));
                self.write(Dest::Reg(word.bits(16, 8) as u8), result, guard);
                if output != 7 {
                    self.store(self.preds[output], self.true_id);
                }
                return Ok(());
            }
        }
        let lane = self.native_lane();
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
        let amount = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, amount, mask);
        let eight = self.uconst(8);
        let segment = spv_shift!(
            self.module,
            OpShiftRightLogical,
            self.uint_ty,
            control,
            eight
        );
        let segment = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, segment, mask);
        let low = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, lane, segment);
        let inverse = spv_unary!(self.module, OpNot, self.uint_ty, segment);
        let clamp = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, control, inverse);
        let clamp = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, clamp, mask);
        let high = spv_binary!(self.module, OpBitwiseOr, self.uint_ty, low, clamp);
        let mode = word.bits(58, 2);
        let index = match mode {
            0 => {
                let index = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, amount, inverse);
                spv_binary!(self.module, OpBitwiseOr, self.uint_ty, low, index)
            }
            1 => spv_binary!(self.module, OpISub, self.uint_ty, lane, amount),
            2 => spv_binary!(self.module, OpIAdd, self.uint_ty, lane, amount),
            _ => spv_binary!(self.module, OpBitwiseXor, self.uint_ty, lane, amount),
        };
        let valid = if mode == 1 {
            let no_underflow =
                spv_binary!(self.module, OpUGreaterThanEqual, self.bool_ty, lane, amount);
            let in_segment =
                spv_binary!(self.module, OpUGreaterThanEqual, self.bool_ty, index, low);
            spv_binary!(
                self.module,
                OpLogicalAnd,
                self.bool_ty,
                no_underflow,
                in_segment
            )
        } else {
            spv_binary!(self.module, OpULessThanEqual, self.bool_ty, index, high)
        };
        let index = self.module.select(self.uint_ty, valid, index, lane);
        let result = self.native_shuffle(input, index);
        self.write(Dest::Reg(word.bits(16, 8) as u8), result, guard);
        if output != 7 {
            self.store(self.preds[output], valid);
        }
        Ok(())
    }

    pub(super) fn native_match(&mut self, word: Word) -> Result<(), Error> {
        if self.native_warp32() {
            let scope = self.uconst(3);
            let source = word.bits(24, 8) as u8;
            let mut all = self.true_id;
            for component in 0..if word.bits(73, 1) != 0 { 2 } else { 1 } {
                let value = self.reg(source + component);
                let same = spv_result!(self.module, OpGroupNonUniformAllEqual, self.bool_ty, execution: IdScope::from(scope), value: IdRef::from(value));
                all = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, all, same);
            }
            let dest = word.bits(81, 3) as usize;
            if dest != 7 {
                self.store(self.preds[dest], all);
            }
            return Ok(());
        }
        let active = self.native_ballot(self.true_id);
        let first = self.module.ext(self.int_ty, self.glsl, 73, &[active]);
        let first = self.bitcast(self.uint_ty, first);
        let source = word.bits(24, 8) as u8;
        let mut equal = self.true_id;
        for component in 0..if word.bits(73, 1) != 0 { 2 } else { 1 } {
            let value = self.reg(source + component);
            let other = self.native_shuffle(value, first);
            let same = spv_binary!(self.module, OpIEqual, self.bool_ty, value, other);
            equal = spv_binary!(self.module, OpLogicalAnd, self.bool_ty, equal, same);
        }
        let votes = self.native_ballot(equal);
        let all = spv_binary!(self.module, OpIEqual, self.bool_ty, votes, active);
        let dest = word.bits(81, 3) as usize;
        if dest != 7 {
            self.store(self.preds[dest], all);
        }
        Ok(())
    }

    pub(super) fn native_redux(&mut self, word: Word) -> Result<(), Error> {
        let mode = word.word(2) & !0x200;
        let signed = word.bits(73, 1) != 0;
        if !matches!(mode, 0xc000 | 0x10000 | 0x14000 | 0x4000 | 0x8000) {
            return Err(self.native_mode(word));
        }
        let value = self.reg(word.bits(24, 8) as u8);
        let value = if signed {
            self.bitcast(self.int_ty, value)
        } else {
            value
        };
        let ty = if signed { self.int_ty } else { self.uint_ty };
        let scope = self.uconst(3);
        let (operation, cluster_size) = if self.native_warp32() {
            (GroupOperation::Reduce, None)
        } else {
            (
                GroupOperation::ClusteredReduce,
                Some(IdRef::from(self.uconst(32))),
            )
        };
        let result = match (mode, signed) {
            (0xc000, _) => {
                spv_result!(self.module, OpGroupNonUniformIAdd, ty, execution: IdScope::from(scope), operation: operation, value: IdRef::from(value), cluster_size: cluster_size)
            }
            (0x10000, true) => {
                spv_result!(self.module, OpGroupNonUniformSMin, ty, execution: IdScope::from(scope), operation: operation, value: IdRef::from(value), cluster_size: cluster_size)
            }
            (0x10000, false) => {
                spv_result!(self.module, OpGroupNonUniformUMin, ty, execution: IdScope::from(scope), operation: operation, value: IdRef::from(value), cluster_size: cluster_size)
            }
            (0x14000, true) => {
                spv_result!(self.module, OpGroupNonUniformSMax, ty, execution: IdScope::from(scope), operation: operation, value: IdRef::from(value), cluster_size: cluster_size)
            }
            (0x14000, false) => {
                spv_result!(self.module, OpGroupNonUniformUMax, ty, execution: IdScope::from(scope), operation: operation, value: IdRef::from(value), cluster_size: cluster_size)
            }
            (0x4000, _) => {
                spv_result!(self.module, OpGroupNonUniformBitwiseOr, ty, execution: IdScope::from(scope), operation: operation, value: IdRef::from(value), cluster_size: cluster_size)
            }
            (0x8000, _) => {
                spv_result!(self.module, OpGroupNonUniformBitwiseXor, ty, execution: IdScope::from(scope), operation: operation, value: IdRef::from(value), cluster_size: cluster_size)
            }
            _ => unreachable!(),
        };
        let result = if signed {
            self.bitcast(self.uint_ty, result)
        } else {
            result
        };
        self.write(Dest::Ur(word.bits(16, 8) as u8), result, Guard::always());
        Ok(())
    }

    pub(super) fn native_r2ur(&mut self, word: Word, guard: Guard) -> Result<(), Error> {
        if guard.is_always() {
            let index = self
                .native
                .as_ref()
                .map_or(u32::MAX, |native| native.site / 16);
            let proven = self
                .native
                .as_ref()
                .is_some_and(|native| native.uniform_r2ur.binary_search(&index).is_ok());
            if proven {
                let source = self.reg(word.bits(24, 8) as u8);
                self.write(Dest::Ur(word.bits(16, 8) as u8), source, Guard::always());
                return Ok(());
            }
        }
        if self.native_warp32() && guard.is_always() {
            let source = self.reg(word.bits(24, 8) as u8);
            let scope = self.uconst(3);
            let value = spv_result!(self.module, OpGroupNonUniformBroadcastFirst, self.uint_ty, execution: IdScope::from(scope), value: IdRef::from(source));
            self.write(Dest::Ur(word.bits(16, 8) as u8), value, Guard::always());
            return Ok(());
        }
        let (first, participants) = self.native_r2ur_election(guard);
        let source = self.reg(word.bits(24, 8) as u8);
        let value = self.native_shuffle(source, first);
        let any = self.native_r2ur_any(participants);
        self.native_r2ur_write(word, value, any);
        Ok(())
    }

    /// The caller lends only the current legal-entry interval. No guard,
    /// barrier or intervening operation may change the executing lane set.
    /// Source registers may differ between lanes: keep every actual shuffle.
    pub(in crate::emit) fn native_vertex_r2ur_region(
        &mut self,
        instructions: &[Inst],
        start: usize,
        available: usize,
    ) -> usize {
        if self.native.is_none() || self.native_warp32() {
            return 0;
        }
        let candidates = (start..start + available).map_while(|at| {
            let Inst::Native { word, guard } = instructions[at] else {
                return None;
            };
            (word.opcode() == 0x3c2
                && guard.is_always()
                && !self.shared_load_barrier.contains(&at)
                && !self.shared_branch_barrier.contains(&at))
            .then_some(word)
        });
        let count = candidates.count();
        if count < 2 {
            return 0;
        }
        let (first, participants) = self.native_r2ur_election(Guard::always());
        let lane = self.native_shuffle_index(first);
        let any = self.native_r2ur_any(participants);
        for (offset, &inst) in instructions[start..start + count].iter().enumerate() {
            let Inst::Native { word, .. } = inst else {
                unreachable!("qualified vertex R2UR interval");
            };
            let native = self.native.as_mut().unwrap();
            native.site = (start + offset) as u32 * 16;
            native.instruction = Some(word);
            let source = self.reg(word.bits(24, 8) as u8);
            let value = self.native_shuffle_absolute(source, lane);
            self.native_r2ur_write(word, value, any);
        }
        count
    }

    fn native_r2ur_election(&mut self, guard: Guard) -> (u32, u32) {
        let enabled = self.guard(guard);
        let participants = self.native_ballot(enabled);
        let first = self.module.ext(self.int_ty, self.glsl, 73, &[participants]);
        let first = self.bitcast(self.uint_ty, first);
        (first, participants)
    }

    fn native_r2ur_any(&mut self, participants: u32) -> u32 {
        spv_binary!(
            self.module,
            OpINotEqual,
            self.bool_ty,
            participants,
            self.zero
        )
    }

    fn native_r2ur_write(&mut self, word: Word, value: u32, any: u32) {
        let target = word.bits(16, 8) as usize;
        if target < 63 {
            let old = self.module.load(self.uint_ty, self.urs[target]);
            let value = self.module.select(self.uint_ty, any, value, old);
            self.store(self.urs[target], value);
        }
    }

    fn native_round_half(&mut self, value: u32) -> u32 {
        let zero = self.fconst(0);
        let pair = self.module.construct(self.vec2, &[value, zero]);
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
        let depth = matrix::depth(word).ok_or_else(|| self.native_mode(word))?;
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
        let low = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, lane, three);
        let a_mask = self.uconst(0x1c);
        let a_base = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, lane, a_mask);
        let b_base = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, low, three);
        for pair in 0..depth / 2 {
            let pair_lane = self.uconst(u32::from(pair & 3));
            let a_lane = spv_binary!(self.module, OpIAdd, self.uint_ty, a_base, pair_lane);
            let b_lane = spv_binary!(self.module, OpIAdd, self.uint_ty, b_base, pair_lane);
            for row in 0..2u8 {
                let packed = self.reg(a + if pair >= 4 { 2 } else { 0 } + row);
                let packed = self.native_shuffle(packed, a_lane);
                let av = self.unpack(packed);
                for col in 0..2u8 {
                    let col_lane = self.uconst(u32::from(col) * 4);
                    let from = spv_binary!(self.module, OpIAdd, self.uint_ty, b_lane, col_lane);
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
            let pair = self
                .module
                .construct(self.vec2, &accum[row as usize * 2..row as usize * 2 + 2]);
            let packed = self.module.ext(self.uint_ty, self.glsl, 58, &[pair]);
            self.write(Dest::Reg(dest + row), packed, guard);
        }
        Ok(())
    }
}
