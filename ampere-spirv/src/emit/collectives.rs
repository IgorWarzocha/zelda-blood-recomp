//! Warp transfers, register permutations and predicate collectives.
use super::*;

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
        let mut index = self.zero;
        for (lane, source) in sources.into_iter().enumerate() {
            let bit = self.guard(source);
            let one = self
                .module
                .with_id(169, self.uint_ty, &[bit, self.one, self.zero]);
            let shifted = if lane == 2 {
                one
            } else {
                let amount = self.uconst(2 - lane as u32);
                self.module.with_id(196, self.uint_ty, &[one, amount])
            };
            index = self.module.with_id(197, self.uint_ty, &[index, shifted]);
        }
        let table = self.uconst(u32::from(lut));
        let shifted = self.module.with_id(194, self.uint_ty, &[table, index]);
        let bit = self.module.with_id(199, self.uint_ty, &[shifted, self.one]);
        let flag = self.module.with_id(171, self.bool_ty, &[bit, self.zero]);
        let flag = if guard.is_always() {
            flag
        } else {
            let old = self.module.load(self.bool_ty, self.preds[dest as usize]);
            let cond = self.guard(guard);
            self.module.with_id(169, self.bool_ty, &[cond, flag, old])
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
        guard: Guard,
    ) -> Result<(), Error> {
        let a = self.reg(a);
        let c = self.reg(c);
        let mut acc = self.zero;
        for lane in 0..4 {
            let select = (selector >> (lane * 4)) & 0xf;
            let source = if select & 4 == 0 { a } else { c };
            let position = (select & 3) * 8;
            let amount = self.uconst(position);
            let shifted = self.module.with_id(194, self.uint_ty, &[source, amount]);
            let byte = if select & 8 == 0 {
                let mask = self.uconst(0xff);
                self.module.with_id(199, self.uint_ty, &[shifted, mask])
            } else {
                let sign_at = self.uconst(7);
                let sign = self.module.with_id(194, self.uint_ty, &[shifted, sign_at]);
                let bit = self.module.with_id(199, self.uint_ty, &[sign, self.one]);
                let flag = self.module.with_id(171, self.bool_ty, &[bit, self.zero]);
                let ones = self.uconst(0xff);
                self.module
                    .with_id(169, self.uint_ty, &[flag, ones, self.zero])
            };
            let place = self.uconst(lane * 8);
            let placed = self.module.with_id(196, self.uint_ty, &[byte, place]);
            acc = self.module.with_id(197, self.uint_ty, &[acc, placed]);
        }
        self.write(Dest::Reg(dest), acc, guard);
        Ok(())
    }

    pub(super) fn warp_match(&mut self, src: u8, pred: u8, guard: Guard) -> Result<(), Error> {
        if pred >= 7 {
            return Ok(());
        }
        let value = self.reg(src);
        let scope = self.uconst(3);
        let same = self.module.with_id(336, self.bool_ty, &[scope, value]);
        let old = self.module.load(self.bool_ty, self.preds[pred as usize]);
        let chosen = if guard.is_always() {
            same
        } else {
            let cond = self.guard(guard);
            self.module.with_id(169, self.bool_ty, &[cond, same, old])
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
        let low = self.module.with_id(199, self.uint_ty, &[lane, three]);
        let base = self.module.with_id(132, self.uint_ty, &[low, eight]);
        let high = self.module.with_id(194, self.uint_ty, &[lane, three]);
        let from = self.module.with_id(128, self.uint_ty, &[base, high]);
        let row = self.native_shuffle(value, from);
        let other_lane = self.module.with_id(128, self.uint_ty, &[from, four]);
        let other = self.native_shuffle(value, other_lane);
        let low_half = self.uconst(0xffff);
        let row_low = self.module.with_id(199, self.uint_ty, &[row, low_half]);
        let sixteen = self.uconst(16);
        let other_high = self.module.with_id(196, self.uint_ty, &[other, sixteen]);
        let packed = self
            .module
            .with_id(197, self.uint_ty, &[row_low, other_high]);
        self.write(Dest::Reg(dest), packed, guard);
        Ok(())
    }

    pub(super) fn r2p(&mut self, src: u8, mask: u32, byte: u32, guard: Guard) -> Result<(), Error> {
        let value = self.reg(src);
        let shift = self.uconst(byte * 8);
        let byte_val = self.module.with_id(194, self.uint_ty, &[value, shift]);
        let cond = self.guard(guard);
        for bit in 0..7 {
            if mask & (1 << bit) == 0 {
                continue;
            }
            let amount = self.uconst(bit);
            let shifted = self.module.with_id(194, self.uint_ty, &[byte_val, amount]);
            let isolated = self.module.with_id(199, self.uint_ty, &[shifted, self.one]);
            let flag = self
                .module
                .with_id(171, self.bool_ty, &[isolated, self.zero]);
            let old = self.module.load(self.bool_ty, self.preds[bit as usize]);
            let chosen = if guard.is_always() {
                flag
            } else {
                self.module.with_id(169, self.bool_ty, &[cond, flag, old])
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
            let one = self
                .module
                .with_id(169, self.uint_ty, &[flag, bit_value, self.zero]);
            bits = self.module.with_id(197, self.uint_ty, &[bits, one]);
        }
        let base = self.reg(src);
        let shift = self.uconst(byte * 8);
        let clear = self.uconst(!(0xffu32 << (byte * 8)));
        let kept = self.module.with_id(199, self.uint_ty, &[base, clear]);
        let placed = self.module.with_id(196, self.uint_ty, &[bits, shift]);
        let merged = self.module.with_id(197, self.uint_ty, &[kept, placed]);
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
            let ballot = self.module.with_id(339, self.vec4u, &[scope, flag]);
            self.module.with_id(81, self.uint_ty, &[ballot, 0])
        } else {
            let opcode = if op == 0 { 334 } else { 335 };
            let bit = self.module.with_id(opcode, self.bool_ty, &[scope, flag]);
            self.module
                .with_id(169, self.uint_ty, &[bit, self.one, self.zero])
        };
        self.write(dest, value, guard);
        Ok(())
    }
}
