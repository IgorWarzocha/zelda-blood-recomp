//! Packed-half arithmetic and float/half conversion.
use super::*;

impl Gen {
    pub(super) fn hadd(&mut self, a: Operand, b: Operand) -> Result<u32, Error> {
        let a = self.operand(a, false)?;
        let b = self.operand(b, false)?;
        let left = self.unpack(a);
        let right = self.unpack(b);
        let x = self.module.with_id(129, self.float_ty, &[left.0, right.0]);
        let y = self.module.with_id(129, self.float_ty, &[left.1, right.1]);
        let pair = self.module.with_id(80, self.vec2, &[x, y]);
        Ok(self.module.ext(self.uint_ty, self.glsl, 58, &[pair]))
    }

    pub(super) fn hmul(&mut self, a: Operand, b: Operand) -> Result<u32, Error> {
        let a = self.operand(a, false)?;
        let b = self.operand(b, false)?;
        let left = self.unpack(a);
        let right = self.unpack(b);
        let x = self.module.with_id(133, self.float_ty, &[left.0, right.0]);
        let y = self.module.with_id(133, self.float_ty, &[left.1, right.1]);
        let pair = self.module.with_id(80, self.vec2, &[x, y]);
        Ok(self.module.ext(self.uint_ty, self.glsl, 58, &[pair]))
    }

    pub(super) fn hfma(&mut self, a: Operand, b: Operand, c: Operand) -> Result<u32, Error> {
        let a = self.operand(a, false)?;
        let b = self.operand(b, false)?;
        let c = self.operand(c, false)?;
        let left = self.unpack(a);
        let right = self.unpack(b);
        let add = self.unpack(c);
        let x = self
            .module
            .ext(self.float_ty, self.glsl, 50, &[left.0, right.0, add.0]);
        let y = self
            .module
            .ext(self.float_ty, self.glsl, 50, &[left.1, right.1, add.1]);
        let pair = self.module.with_id(80, self.vec2, &[x, y]);
        Ok(self.module.ext(self.uint_ty, self.glsl, 58, &[pair]))
    }

    pub(super) fn pack_f16(&mut self, a: Operand, b: Operand) -> Result<u32, Error> {
        let a = self.operand(a, false)?;
        let b = self.operand(b, false)?;
        let x = self.bitcast(self.float_ty, a);
        let y = self.bitcast(self.float_ty, b);
        let pair = self.module.with_id(80, self.vec2, &[x, y]);
        Ok(self.module.ext(self.uint_ty, self.glsl, 58, &[pair]))
    }

    pub(super) fn f2ip(&mut self, a: Operand, b: Operand) -> Result<u32, Error> {
        let a = self.operand(a, false)?;
        let b = self.operand(b, false)?;
        let scale = self.fconst(0x437f_0000);
        let left = self.bitcast(self.float_ty, a);
        let right = self.bitcast(self.float_ty, b);
        let left = self.module.fmul(self.float_ty, left, scale);
        let right = self.module.fmul(self.float_ty, right, scale);
        let left = self.module.with_id(109, self.uint_ty, &[left]);
        let right = self.module.with_id(109, self.uint_ty, &[right]);
        let mask = self.uconst(0xff);
        let left = self.module.with_id(199, self.uint_ty, &[left, mask]);
        let right = self.module.with_id(199, self.uint_ty, &[right, mask]);
        let eight = self.uconst(8);
        let right = self.module.with_id(196, self.uint_ty, &[right, eight]);
        Ok(self.module.with_id(197, self.uint_ty, &[left, right]))
    }

    pub(super) fn unpack(&mut self, value: u32) -> (u32, u32) {
        let pair = self.module.ext(self.vec2, self.glsl, 62, &[value]);
        let x = self.module.with_id(81, self.float_ty, &[pair, 0]);
        let y = self.module.with_id(81, self.float_ty, &[pair, 1]);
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
                1 => self.module.with_id(131, self.float_ty, &[left, right]),
                2 => self.module.with_id(131, self.float_ty, &[right, left]),
                3 => right,
                _ => self.module.with_id(129, self.float_ty, &[left, right]),
            };
        }
        let pair = self.module.with_id(80, self.vec2, &out);
        let packed = self.module.ext(self.uint_ty, self.glsl, 58, &[pair]);
        self.write(Dest::Reg(dest), packed, guard);
        Ok(())
    }
}
