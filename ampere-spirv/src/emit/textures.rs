//! Texture lookup operands, results and query lowering.
use super::*;

impl Gen {
    pub(super) fn tex_size(&mut self, dest: u8, index: u32, guard: Guard) -> Result<(), Error> {
        let (var, element, sampled_ty, image_ty) = self.images[&1];
        let index = self.uconst(index);
        let pointer = self.module.access_chain(element, var, &[index]);
        let sampled = self.module.load(sampled_ty, pointer);
        let image = self.module.with_id(100, image_ty, &[sampled]);
        let lod = self.zero;
        let size = self.module.with_id(103, self.vec2u, &[image, lod]);
        let bits = self.module.with_id(81, self.uint_ty, &[size, 0]);
        self.write(Dest::Reg(dest), bits, guard);
        Ok(())
    }

    pub(super) fn implicit_lod(&self) -> bool {
        matches!(self.stage, Stage::Fragment)
    }

    pub(super) fn sampled(&mut self, index: u32) -> (u32, u32) {
        let (var, element, sampled_ty, _) = self.images[&1];
        let index = self.uconst(index);
        let pointer = self.module.access_chain(element, var, &[index]);
        let sampled = self.module.load(sampled_ty, pointer);
        (sampled, index)
    }

    pub(super) fn write_vec4_mask(
        &mut self,
        dest: u8,
        vector: u32,
        mask: u8,
        guard: Guard,
        float: bool,
    ) {
        let mut slot = 0u8;
        for component in 0u32..4 {
            if mask & (1 << component) == 0 {
                continue;
            }
            let ty = if float { self.float_ty } else { self.uint_ty };
            let lane = self.module.with_id(81, ty, &[vector, component]);
            let bits = if float {
                self.bitcast(self.uint_ty, lane)
            } else {
                lane
            };
            self.write(Dest::Reg(dest.wrapping_add(slot)), bits, guard);
            slot += 1;
        }
    }

    pub(super) fn gather(
        &mut self,
        dest: u8,
        index: u32,
        x: u8,
        y: u8,
        component: u32,
        guard: Guard,
    ) -> Result<(), Error> {
        let (sampled, _) = self.sampled(index);
        let x = self.reg(x);
        let y = self.reg(y);
        let x = self.bitcast(self.float_ty, x);
        let y = self.bitcast(self.float_ty, y);
        let coord = self.module.with_id(80, self.vec2, &[x, y]);
        let comp = self.uconst(component);
        let taps = if self.implicit_lod() {
            self.module.with_id(96, self.vec4, &[sampled, coord, comp])
        } else {
            let lod = self.fconst(0);
            self.module
                .with_id(88, self.vec4, &[sampled, coord, 2, lod])
        };
        self.write_vec4_mask(dest, taps, 0xf, guard, true);
        Ok(())
    }

    pub(super) fn query_lod(
        &mut self,
        dest: u8,
        index: u32,
        coords: [u8; 3],
        count: u8,
        guard: Guard,
    ) -> Result<(), Error> {
        let (sampled, _) = self.sampled(index);
        let _ = count;
        let x = self.reg(coords[0]);
        let y = self.reg(coords[1]);
        let x = self.bitcast(self.float_ty, x);
        let y = self.bitcast(self.float_ty, y);
        let coord = self.module.with_id(80, self.vec2, &[x, y]);
        if !self.implicit_lod() {
            self.write(Dest::Reg(dest), self.zero, guard);
            return Ok(());
        }
        let lod = self.module.with_id(105, self.vec2, &[sampled, coord]);
        let raw = self.module.with_id(81, self.float_ty, &[lod, 0]);
        let scale = self.fconst(0x4380_0000);
        let scaled = self.module.fmul(self.float_ty, raw, scale);
        let fixed = self.module.with_id(110, self.int_ty, &[scaled]);
        let bits = self.bitcast(self.uint_ty, fixed);
        self.write(Dest::Reg(dest), bits, guard);
        Ok(())
    }

    pub(super) fn tex_grad(
        &mut self,
        dest: u8,
        index: u32,
        coords: [u8; 3],
        deriv: u8,
        count: u8,
        mask: u8,
        guard: Guard,
    ) -> Result<(), Error> {
        let _ = count;
        let (sampled, _) = self.sampled(index);
        let x = self.reg(coords[0]);
        let y = self.reg(coords[1]);
        let d0 = self.reg(deriv);
        let d1 = self.reg(deriv.wrapping_add(1));
        let d2 = self.reg(deriv.wrapping_add(2));
        let d3 = self.reg(deriv.wrapping_add(3));
        let x = self.bitcast(self.float_ty, x);
        let y = self.bitcast(self.float_ty, y);
        let coord = self.module.with_id(80, self.vec2, &[x, y]);
        let dx0 = self.bitcast(self.float_ty, d0);
        let dx1 = self.bitcast(self.float_ty, d1);
        let dy0 = self.bitcast(self.float_ty, d2);
        let dy1 = self.bitcast(self.float_ty, d3);
        let dx = self.module.with_id(80, self.vec2, &[dx0, dx1]);
        let dy = self.module.with_id(80, self.vec2, &[dy0, dy1]);
        let sampled_vec = self
            .module
            .with_id(88, self.vec4, &[sampled, coord, 4, dx, dy]);
        self.write_vec4_mask(dest, sampled_vec, mask, guard, true);
        Ok(())
    }

    pub(super) fn fetch(
        &mut self,
        dest: u8,
        index: u32,
        coords: [u8; 3],
        count: u8,
        mask: u8,
        guard: Guard,
    ) -> Result<(), Error> {
        let (var, element, sampled_ty, image_ty) = self.images[&1];
        let index = self.uconst(index);
        let pointer = self.module.access_chain(element, var, &[index]);
        let sampled = self.module.load(sampled_ty, pointer);
        let image = self.module.with_id(100, image_ty, &[sampled]);
        let _ = count;
        let x = self.reg(coords[0]);
        let y = self.reg(coords[1]);
        let coord = self.module.with_id(80, self.vec2u, &[x, y]);
        let fetched = self.module.with_id(95, self.vec4, &[image, coord]);
        self.write_vec4_mask(dest, fetched, mask, guard, true);
        Ok(())
    }

    pub(super) fn tex(
        &mut self,
        dest: u8,
        index: u32,
        index_reg: Option<u8>,
        dim: u8,
        regs: [u8; 4],
        mask: u8,
        guard: Guard,
    ) -> Result<(), Error> {
        let (key, coords) = match dim {
            2 | 3 => (dim, 3u8),
            _ => (1, 2),
        };
        let Some((var, element, sampled_ty, _)) = self.images.get(&key).copied() else {
            return Err(Error::Mode {
                index: 0,
                opcode: 0,
            });
        };
        let index = match index_reg {
            Some(reg) => self.reg(reg),
            None => self.uconst(index),
        };
        let pointer = self.module.access_chain(element, var, &[index]);
        let sampled = self.module.load(sampled_ty, pointer);
        let mut values = Vec::new();
        for lane in 0..coords {
            let raw = if lane < 4 {
                self.reg(regs[lane as usize])
            } else {
                self.zero
            };
            values.push(self.bitcast(self.float_ty, raw));
        }
        let coord_ty = match coords {
            1 => self.float_ty,
            3 => self.vec3f,
            4 => self.vec4,
            _ => self.vec2,
        };
        let coord = if coords == 1 {
            values[0]
        } else {
            self.module.with_id(80, coord_ty, &values)
        };
        let sampled_vec = if self.implicit_lod() {
            self.module.with_id(87, self.vec4, &[sampled, coord])
        } else {
            let lod = self.fconst(0);
            self.module
                .with_id(88, self.vec4, &[sampled, coord, 2, lod])
        };
        let mut slot = 0u8;
        for component in 0u32..4 {
            if mask & (1 << component) == 0 {
                continue;
            }
            let lane = self
                .module
                .with_id(81, self.float_ty, &[sampled_vec, component]);
            let bits = self.bitcast(self.uint_ty, lane);
            self.write(Dest::Reg(dest.wrapping_add(slot)), bits, guard);
            slot += 1;
        }
        Ok(())
    }
}
