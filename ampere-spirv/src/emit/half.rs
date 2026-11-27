//! Packed-half arithmetic and float/half conversion.
use super::*;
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

    pub(super) fn f2ip(&mut self, a: Operand, b: Operand) -> Result<u32, Error> {
        let a = self.operand(a, false)?;
        let b = self.operand(b, false)?;
        let scale = self.fconst(0x437f_0000);
        let left = self.bitcast(self.float_ty, a);
        let right = self.bitcast(self.float_ty, b);
        let left = self.module.fmul(self.float_ty, left, scale);
        let right = self.module.fmul(self.float_ty, right, scale);
        let left =
            spv_result!(self.module, OpConvertFToU, self.uint_ty, float_value: IdRef::from(left));
        let right =
            spv_result!(self.module, OpConvertFToU, self.uint_ty, float_value: IdRef::from(right));
        let mask = self.uconst(0xff);
        let left = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, left, mask);
        let right = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, right, mask);
        let eight = self.uconst(8);
        let right = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, right, eight);
        Ok(spv_binary!(
            self.module,
            OpBitwiseOr,
            self.uint_ty,
            left,
            right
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
