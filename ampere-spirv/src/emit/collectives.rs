//! Warp transfers, register permutations and predicate collectives.
use super::*;
use rspirv2::operand::{IdRef, IdScope};

impl Gen {
    pub(super) fn plop(
        &mut self,
        dest: u8,
        lut: u8,
        sources: [Guard; 3],
        guard: Guard,
    ) -> Result<(), Error> {
        if dest >= 7 {
            return Ok(());
        }
        let inputs = sources.map(|source| self.guard(source));
        let flag = self.logic3(inputs, lut, true);
        let flag = if guard.is_always() {
            flag
        } else {
            let old = self.module.load(self.bool_ty, self.preds[dest as usize]);
            let cond = self.guard(guard);
            self.module.select(self.bool_ty, cond, flag, old)
        };
        self.store(self.preds[dest as usize], flag);
        Ok(())
    }

    pub(super) fn prmt(
        &mut self,
        dest: u8,
        a: u8,
        c: u8,
        selector: u32,
        uniform: bool,
        guard: Guard,
    ) -> Result<(), Error> {
        let a = if uniform {
            self.native_uniform(u32::from(a))
        } else {
            self.reg(a)
        };
        let c = if uniform {
            self.native_uniform(u32::from(c))
        } else {
            self.reg(c)
        };
        let mut acc = self.zero;
        for lane in 0..4 {
            let select = (selector >> (lane * 4)) & 0xf;
            let source = if select & 4 == 0 { a } else { c };
            let position = (select & 3) * 8;
            let amount = self.uconst(position);
            let shifted = spv_shift!(
                self.module,
                OpShiftRightLogical,
                self.uint_ty,
                source,
                amount
            );
            let byte = if select & 8 == 0 {
                let mask = self.uconst(0xff);
                spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, shifted, mask)
            } else {
                let sign_at = self.uconst(7);
                let sign = spv_shift!(
                    self.module,
                    OpShiftRightLogical,
                    self.uint_ty,
                    shifted,
                    sign_at
                );
                let bit = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, sign, self.one);
                let flag = spv_binary!(self.module, OpINotEqual, self.bool_ty, bit, self.zero);
                let ones = self.uconst(0xff);
                self.module.select(self.uint_ty, flag, ones, self.zero)
            };
            let place = self.uconst(lane * 8);
            let placed = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, byte, place);
            acc = spv_binary!(self.module, OpBitwiseOr, self.uint_ty, acc, placed);
        }
        self.write(
            if uniform {
                Dest::Ur(dest)
            } else {
                Dest::Reg(dest)
            },
            acc,
            guard,
        );
        Ok(())
    }

    pub(super) fn warp_match(&mut self, src: u8, pred: u8, guard: Guard) -> Result<(), Error> {
        if pred >= 7 {
            return Ok(());
        }
        let value = self.reg(src);
        let scope = self.uconst(3);
        let same = spv_result!(self.module, OpGroupNonUniformAllEqual, self.bool_ty, execution: IdScope::from(scope), value: IdRef::from(value));
        let old = self.module.load(self.bool_ty, self.preds[pred as usize]);
        let chosen = if guard.is_always() {
            same
        } else {
            let cond = self.guard(guard);
            self.module.select(self.bool_ty, cond, same, old)
        };
        self.store(self.preds[pred as usize], chosen);
        Ok(())
    }

    pub(super) fn transpose(&mut self, dest: u8, src: u8, guard: Guard) -> Result<(), Error> {
        let value = self.reg(src);
        let lane = self.native_lane();
        let three = self.uconst(3);
        let eight = self.uconst(8);
        let four = self.uconst(4);
        let low = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, lane, three);
        let base = spv_binary!(self.module, OpIMul, self.uint_ty, low, eight);
        let high = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, lane, three);
        let from = spv_binary!(self.module, OpIAdd, self.uint_ty, base, high);
        let row = self.native_shuffle(value, from);
        let other_lane = spv_binary!(self.module, OpIAdd, self.uint_ty, from, four);
        let other = self.native_shuffle(value, other_lane);
        let low_half = self.uconst(0xffff);
        let row_low = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, row, low_half);
        let sixteen = self.uconst(16);
        let other_high = spv_shift!(
            self.module,
            OpShiftLeftLogical,
            self.uint_ty,
            other,
            sixteen
        );
        let packed = spv_binary!(self.module, OpBitwiseOr, self.uint_ty, row_low, other_high);
        self.write(Dest::Reg(dest), packed, guard);
        Ok(())
    }

    pub(super) fn r2p(&mut self, src: u8, mask: u32, byte: u32, guard: Guard) -> Result<(), Error> {
        let value = self.reg(src);
        let shift = self.uconst(byte * 8);
        let byte_val = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, value, shift);
        let cond = self.guard(guard);
        for bit in 0..7 {
            if mask & (1 << bit) == 0 {
                continue;
            }
            let amount = self.uconst(bit);
            let shifted = spv_shift!(
                self.module,
                OpShiftRightLogical,
                self.uint_ty,
                byte_val,
                amount
            );
            let isolated = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, shifted, self.one);
            let flag = spv_binary!(self.module, OpINotEqual, self.bool_ty, isolated, self.zero);
            let old = self.module.load(self.bool_ty, self.preds[bit as usize]);
            let chosen = if guard.is_always() {
                flag
            } else {
                self.module.select(self.bool_ty, cond, flag, old)
            };
            self.store(self.preds[bit as usize], chosen);
        }
        Ok(())
    }

    pub(super) fn p2r(
        &mut self,
        dest: u8,
        src: u8,
        mask: u32,
        byte: u32,
        uniform: bool,
        guard: Guard,
    ) -> Result<(), Error> {
        let mut bits = self.zero;
        for bit in 0..7 {
            if mask & (1 << bit) == 0 {
                continue;
            }
            let pointer = if uniform {
                self.upreds[bit]
            } else {
                self.preds[bit]
            };
            let flag = self.module.load(self.bool_ty, pointer);
            let bit_value = self.uconst(1 << bit);
            let one = self.module.select(self.uint_ty, flag, bit_value, self.zero);
            bits = spv_binary!(self.module, OpBitwiseOr, self.uint_ty, bits, one);
        }
        let base = self.reg(src);
        let shift = self.uconst(byte * 8);
        let clear = self.uconst(!(0xffu32 << (byte * 8)));
        let kept = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, base, clear);
        let placed = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, bits, shift);
        let merged = spv_binary!(self.module, OpBitwiseOr, self.uint_ty, kept, placed);
        let target = if uniform {
            Dest::Ur(dest)
        } else {
            Dest::Reg(dest)
        };
        self.write(target, merged, guard);
        Ok(())
    }

    pub(super) fn vote(
        &mut self,
        dest: Dest,
        pred: Guard,
        op: u8,
        guard: Guard,
    ) -> Result<(), Error> {
        let flag = self.guard(pred);
        let scope = self.uconst(3);
        let value = if op == 2 {
            let ballot = spv_result!(self.module, OpGroupNonUniformBallot, self.vec4u, execution: IdScope::from(scope), predicate: IdRef::from(flag));
            self.module.extract(self.uint_ty, ballot, 0)
        } else {
            let bit = if op == 0 {
                spv_result!(self.module, OpGroupNonUniformAll, self.bool_ty, execution: IdScope::from(scope), predicate: IdRef::from(flag))
            } else {
                spv_result!(self.module, OpGroupNonUniformAny, self.bool_ty, execution: IdScope::from(scope), predicate: IdRef::from(flag))
            };
            self.module.select(self.uint_ty, bit, self.one, self.zero)
        };
        self.write(dest, value, guard);
        Ok(())
    }
}
