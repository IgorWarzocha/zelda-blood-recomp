//! Packed-half arithmetic and float/half conversion.
use super::*;
use crate::decode::ConversionRound;
use rspirv2::operand::IdRef;

impl Gen {
    pub(super) fn pack_f16(&mut self, a: Operand, b: Operand, merge: bool) -> Result<u32, Error> {
        let a = self.operand(a, false)?;
        let b = self.operand(b, false)?;
        let y = self.bitcast(self.float_ty, b);
        // F2FP puts converted B in the low half and A in the high half.
        // MERGE_C copies C's low half into the high half without converting it.
        let x = if merge {
            self.fconst(0)
        } else {
            self.bitcast(self.float_ty, a)
        };
        let pair = self.module.construct(self.vec2, &[y, x]);
        let packed = self.module.ext(self.uint_ty, self.glsl, 58, &[pair]);
        Ok(if merge {
            let sixteen = self.uconst(16);
            let high = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, a, sixteen);
            spv_binary!(self.module, OpBitwiseOr, self.uint_ty, packed, high)
        } else {
            packed
        })
    }

    pub(super) fn f2ip(
        &mut self,
        a: Operand,
        b: Operand,
        rounding: ConversionRound,
    ) -> Result<u32, Error> {
        // Inputs are already in integer range (caller scales to [0, 255] if desired).
        // `a` (bits 32..39) packs into low byte 0..7; `b` (bits 24..31) into high byte 8..15.
        let low_f = self.foperand(a)?;
        let high_f = self.foperand(b)?;
        let round_op = match rounding {
            ConversionRound::NearestEven => 2,
            ConversionRound::Floor => 8,
            ConversionRound::Ceil => 9,
            ConversionRound::Trunc => 3,
        };
        let zero = self.fconst(0);
        let max_u8 = self.fconst(0x437f_0000);
        let to_u8 = |this: &mut Self, value: u32| -> u32 {
            // NMax/NMin are NaN-safe: NaN -> 0.0, <0 -> 0.0, >255/+Inf -> 255.0.
            let rounded = this
                .module
                .ext(this.float_ty, this.glsl, round_op, &[value]);
            let clamped = this
                .module
                .ext(this.float_ty, this.glsl, 80, &[rounded, zero]);
            let clamped = this
                .module
                .ext(this.float_ty, this.glsl, 79, &[clamped, max_u8]);
            spv_result!(this.module, OpConvertFToU, this.uint_ty, float_value: IdRef::from(clamped))
        };
        let low = to_u8(self, low_f);
        let high = to_u8(self, high_f);
        let eight = self.uconst(8);
        let high = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, high, eight);
        Ok(spv_binary!(
            self.module,
            OpBitwiseOr,
            self.uint_ty,
            low,
            high
        ))
    }

    pub(super) fn unpack(&mut self, value: u32) -> (u32, u32) {
        let pair = self.module.ext(self.vec2, self.glsl, 62, &[value]);
        let x = self.module.extract(self.float_ty, pair, 0);
        let y = self.module.extract(self.float_ty, pair, 1);
        (x, y)
    }

    pub(super) fn swz(
        &mut self,
        dest: u8,
        a: u8,
        b: u8,
        lanes: u32,
        guard: Guard,
    ) -> Result<(), Error> {
        let a_bits = self.reg(a);
        let b_bits = self.reg(b);
        let a = self.unpack(a_bits);
        let b = self.unpack(b_bits);
        let zero = self.fconst(0);
        let mut out = [zero, zero];
        for lane in 0..2 {
            let code = (lanes >> (lane * 2)) & 3;
            let (left, right) = if lane == 0 { (a.0, b.0) } else { (a.1, b.1) };
            out[lane] = match code {
                1 => spv_binary!(self.module, OpFSub, self.float_ty, left, right),
                2 => spv_binary!(self.module, OpFSub, self.float_ty, right, left),
                3 => right,
                _ => spv_binary!(self.module, OpFAdd, self.float_ty, left, right),
            };
        }
        let pair = self.module.construct(self.vec2, &out);
        let packed = self.module.ext(self.uint_ty, self.glsl, 58, &[pair]);
        self.write(Dest::Reg(dest), packed, guard);
        Ok(())
    }
}
