//! Native gather, explicit gradients and fixed-point LOD-query results.
use super::images::Declaration;
use super::*;
use crate::instruction::Word;
use rspirv2::core::operands::ImageOperands;
use rspirv2::operand::IdRef;
mod policy;
mod wrap;
pub(super) use policy::Policy;

impl Gen {
    pub(super) fn native_sample_gradients(
        &mut self,
        word: Word,
        operands: &crate::texture::Operands,
    ) -> (u32, u32) {
        let start = usize::from(matches!(word.bits(61, 3), 4 | 5 | 7));
        let values: Vec<_> = operands.coordinates[start..]
            .iter()
            .map(|&register| self.native_float_register(u32::from(register)))
            .collect();
        let ty = if values.len() == 1 {
            self.float_ty
        } else {
            self.module.type_vector(self.float_ty, values.len() as u32)
        };
        let coordinate = self.native_float_coordinate(&values);
        let mut dx = spv_result!(self.module, OpDPdx, ty, p: IdRef::from(coordinate));
        let mut dy = spv_result!(self.module, OpDPdy, ty, p: IdRef::from(coordinate));
        if matches!(word.bits(87, 3), 2 | 6) {
            let bias = self.native_float_register(u32::from(operands.lod.unwrap()));
            let scale = self.module.ext(self.float_ty, self.glsl, 29, &[bias]); // Exp2
            let scale = self.native_float_coordinate(&vec![scale; values.len()]);
            dx = spv_binary!(self.module, OpFMul, ty, dx, scale);
            dy = spv_binary!(self.module, OpFMul, ty, dy, scale);
        }
        (dx, dy)
    }

    fn native_float_register(&mut self, register: u32) -> u32 {
        let value = self.reg(register.min(255) as u8);
        self.bitcast(self.float_ty, value)
    }

    fn native_float_coordinate(&mut self, values: &[u32]) -> u32 {
        if values.len() == 1 {
            values[0]
        } else {
            let ty = self.module.type_vector(self.float_ty, values.len() as u32);
            self.module.construct(ty, values)
        }
    }

    pub(super) fn native_gradient(
        &mut self,
        word: Word,
        image: &Declaration,
        sampled: u32,
        policy: Policy,
    ) -> Result<(), Error> {
        let array = word.bits(61, 3) == 5;
        if !matches!(word.bits(61, 3), 1 | 5)
            || word.bits(76, 4) != 0
            || image.binding.shape != ImageShape::D2
            || image.binding.arrayed != array
        {
            return Err(self.native_mode(word));
        }
        let a = word.bits(24, 8);
        let b = word.bits(32, 8);
        let mut values = vec![
            self.native_float_register(a),
            self.native_float_register(a + 1),
        ];
        if array {
            // TXD's packed parameter follows x,y; its low16 bits are layer.
            let packed = self.reg((a + 2).min(255) as u8);
            let mask = self.uconst(65535);
            let layer = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, packed, mask);
            values.push(spv_result!(self.module, OpConvertUToF, self.float_ty, unsigned_value: IdRef::from(layer)));
        }
        // SM50+/Ampere TXD packs 2D gradients interleaved by coordinate axis:
        // (b, b+1, b+2, b+3) = (dU/dx, dU/dy, dV/dx, dV/dy).
        // SPIR-V OpImageSampleExplicitLod Grad expects dPdx = (dU/dx, dV/dx)
        // and dPdy = (dU/dy, dV/dy).
        let x = [
            self.native_float_register(b),
            self.native_float_register(b + 2),
        ];
        let y = [
            self.native_float_register(b + 1),
            self.native_float_register(b + 3),
        ];
        let dx = self.native_float_coordinate(&x);
        let dy = self.native_float_coordinate(&y);
        let mut gradients = Some((dx, dy));
        self.native_sampler_coordinates(&mut values, image, policy, &mut gradients);
        let (dx, dy) = gradients.unwrap();
        let coordinate = self.native_float_coordinate(&values);
        let ty = self.module.type_vector(image.scalar, 4);
        let result = spv_result!(self.module, OpImageSampleExplicitLod, ty, sampled_image: IdRef::from(sampled), coordinate: IdRef::from(coordinate), image_operands: { let mut image_operands = ImageOperands::new(); image_operands.set_grad(Some((IdRef::from(dx), IdRef::from(dy)))); image_operands });
        let values = self.native_sample_components(word, image, result);
        self.native_texture_results(word, &values);
        Ok(())
    }

    pub(super) fn native_query_lod(
        &mut self,
        word: Word,
        image: &Declaration,
        sampled: u32,
    ) -> Result<(), Error> {
        let dim = word.bits(61, 3);
        if self.stage != Stage::Fragment
            || dim > 3
            || word.bits(72, 4) & !3 != 0
            || image.binding.arrayed
        {
            return Err(self.native_mode(word));
        }
        let count = [1u32, 2, 3, 3][dim as usize];
        let a = word.bits(24, 8);
        let b = word.bits(32, 8);
        let in_a = if b == 255 || word.opcode() == 0x36a {
            count
        } else {
            count.div_ceil(2)
        };
        let values: Vec<_> = (0..count)
            .map(|i| self.native_float_register(if i < in_a { a + i } else { b + i - in_a }))
            .collect();
        let coordinate = self.native_float_coordinate(&values);
        let result = spv_result!(self.module, OpImageQueryLod, self.vec2, sampled_image: IdRef::from(sampled), coordinate: IdRef::from(coordinate));
        let mut values = Vec::new();
        for component in 0..2 {
            if word.bits(72, 4) & (1 << component) == 0 {
                continue;
            }
            // Ampere reports clamped/unclamped in the opposite GLSL order.
            let value = self.module.extract(self.float_ty, result, component ^ 1);
            let scale = self.fconst(256f32.to_bits());
            let value = self.module.fmul(self.float_ty, value, scale);
            let value = spv_result!(self.module, OpConvertFToS, self.int_ty, float_value: IdRef::from(value));
            values.push(self.bitcast(self.uint_ty, value));
        }
        self.native_texture_results(word, &values);
        Ok(())
    }

    pub(super) fn native_gather(
        &mut self,
        word: Word,
        image: &Declaration,
        sampled: u32,
        policy: Policy,
    ) -> Result<(), Error> {
        let array = word.bits(61, 3) == 5;
        let offset_mode = word.bits(76, 2);
        let depth = word.bits(78, 1) != 0;
        if !matches!(word.bits(61, 3), 1 | 5)
            || offset_mode == 3
            || image.binding.shape != ImageShape::D2
            || image.binding.arrayed != array
            || (depth && !image.binding.depth)
            || (array && (depth || offset_mode != 0))
        {
            return Err(self.native_mode(word));
        }
        let a = word.bits(24, 8);
        let b = word.bits(32, 8);
        let y = if array || offset_mode != 0 || depth {
            a + 1
        } else {
            b
        };
        let mut coordinate = vec![self.native_float_register(a), self.native_float_register(y)];
        if array {
            // As for TEX, native array gather lists layer,x,y.
            let layer = self.reg(a as u8);
            let layer = spv_result!(self.module, OpConvertUToF, self.float_ty, unsigned_value: IdRef::from(layer));
            coordinate = vec![
                self.native_float_register(a + 1),
                self.native_float_register(b),
                layer,
            ];
        }
        self.native_sampler_coordinates(&mut coordinate, image, policy, &mut None);
        let coordinate = self.native_float_coordinate(&coordinate);
        let component = self.uconst(word.bits(87, 2));
        let reference = if depth {
            self.native_float_register(b)
        } else {
            component
        };
        let scalar = if depth { self.float_ty } else { image.scalar };
        let ty = self.module.type_vector(scalar, 4);
        let mut results = Vec::new();
        for tap in 0..if offset_mode == 2 { 4 } else { 1 } {
            let image_operands = if offset_mode != 0 {
                self.native_offset_operand(false)?;
                let packed =
                    self.reg((b + if offset_mode == 2 { tap / 2 } else { 0 }).min(255) as u8);
                let packed = self.bitcast(self.int_ty, packed);
                let width = self.uconst(if offset_mode == 2 { 6 } else { 4 });
                let start_x = self.uconst(if offset_mode == 2 { (tap % 2) * 16 } else { 0 });
                let start_y = self.uconst(if offset_mode == 2 {
                    (tap % 2) * 16 + 8
                } else {
                    4
                });
                let x = spv_result!(self.module, OpBitFieldSExtract, self.int_ty, base: IdRef::from(packed), offset: IdRef::from(start_x), count: IdRef::from(width));
                let y = spv_result!(self.module, OpBitFieldSExtract, self.int_ty, base: IdRef::from(packed), offset: IdRef::from(start_y), count: IdRef::from(width));
                let ty = self.module.type_vector(self.int_ty, 2);
                let offset = self.module.construct(ty, &[x, y]);
                let mut access = ImageOperands::new();
                access.set_offset(Some(IdRef::from(offset)));
                Some(access)
            } else {
                None
            };
            let result = if depth {
                spv_result!(self.module, OpImageDrefGather, ty, sampled_image: IdRef::from(sampled),
                    coordinate: IdRef::from(coordinate), id_ref: IdRef::from(reference), image_operands: image_operands)
            } else {
                spv_result!(self.module, OpImageGather, ty, sampled_image: IdRef::from(sampled),
                    coordinate: IdRef::from(coordinate), component: IdRef::from(reference), image_operands: image_operands)
            };
            results.push(result);
        }
        let mut values = Vec::new();
        for component in 0..4 {
            if word.bits(72, 4) & (1 << component) == 0 {
                continue;
            }
            let result = results[if offset_mode == 2 {
                component as usize
            } else {
                0
            }];
            // Per-pixel offsets name absolute texels relative to i0,j0. A
            // single-offset gather adds its usual 2x2 footprint, so select
            // its i0,j0 lane for every separately issued offset.
            let lane = if offset_mode == 2 { 3 } else { component };
            let value = self.module.extract(scalar, result, lane);
            values.push(if depth || image.binding.component != Scalar::Uint {
                self.bitcast(self.uint_ty, value)
            } else {
                value
            });
        }
        self.native_texture_results(word, &values);
        Ok(())
    }

    fn native_sample_components(
        &mut self,
        word: Word,
        image: &Declaration,
        result: u32,
    ) -> Vec<u32> {
        let mut values = Vec::new();
        for component in 0..4 {
            if word.bits(72, 4) & (1 << component) == 0 {
                continue;
            }
            let value = self.module.extract(image.scalar, result, component);
            values.push(if image.binding.component == Scalar::Uint {
                value
            } else {
                self.bitcast(self.uint_ty, value)
            });
        }
        values
    }
}
