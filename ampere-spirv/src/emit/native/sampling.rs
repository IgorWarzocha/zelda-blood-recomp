//! Native gather, explicit gradients and fixed-point LOD-query results.
use super::images::Declaration;
use super::*;
use crate::instruction::Word;

impl Gen {
    pub(super) fn native_sampler_supported(
        &mut self,
        word: Word,
        image: &Declaration,
        sampler: &SamplerBinding,
        element: u32,
        offset: bool,
        directory_valid: u32,
        sampler_handle: u32,
    ) -> u32 {
        if image.binding.shape == ImageShape::Cube || matches!(word.opcode(), 0xb69 | 0xf69 | 0x36a)
        {
            return self.true_id;
        }
        let dimensions = match image.binding.shape {
            ImageShape::D1 => 1,
            ImageShape::D2 => 2,
            _ => 3,
        };
        let mut supported = self.true_id;
        for (index, modes) in sampler.address_modes.iter().enumerate() {
            if modes[..dimensions]
                .iter()
                .any(|&mode| matches!(mode, 0 | 2) || (mode == 4 && offset))
            {
                // Legacy clamp needs filter-aware edge selection, and mirror
                // offsets precede wrapping. Neither has a Vulkan sampler mode.
                let index = self.uconst(index as u32);
                let other = self.module.with_id(171, self.bool_ty, &[element, index]);
                supported = self.module.with_id(167, self.bool_ty, &[supported, other]);
                let selected = self.module.with_id(170, self.bool_ty, &[element, index]);
                let executed = self
                    .module
                    .with_id(167, self.bool_ty, &[directory_valid, selected]);
                let fault = self.module.id();
                let merge = self.module.id();
                self.module.selection_merge(merge);
                self.module.branch_cond(executed, fault, merge);
                self.module.label_id(fault);
                let raw =
                    u32::from(modes[0]) | (u32::from(modes[1]) << 3) | (u32::from(modes[2]) << 6);
                let access =
                    ACCESS_READ | ACCESS_IMAGE | ACCESS_SAMPLER_WRAP | (raw << SAMPLER_WRAP_SHIFT);
                let address = self.native_widen(sampler_handle);
                let site = self.native.as_ref().unwrap().site;
                self.native_fault(address, 4, access, site);
                self.module.branch(merge);
                self.module.label_id(merge);
            }
        }
        supported
    }

    pub(super) fn native_sampler_coordinates(
        &mut self,
        coordinates: &mut [u32],
        image: &Declaration,
        sampler: &SamplerBinding,
        element: u32,
        gradients: &mut Option<(u32, u32)>,
    ) {
        // Cube addressing is face selection, not S/T/R sampler wrapping.
        let dimensions = match image.binding.shape {
            ImageShape::D1 => 1,
            ImageShape::D2 => 2,
            ImageShape::D3 => 3,
            ImageShape::Cube | ImageShape::Buffer => return,
        };
        for (axis, coordinate) in coordinates[..dimensions].iter_mut().enumerate() {
            let mut mirror = self.false_id;
            let mut has_mirror = false;
            for (index, modes) in sampler.address_modes.iter().enumerate() {
                let mode = modes[axis];
                if mode != 4 {
                    continue;
                }
                let index = self.uconst(index as u32);
                let selected = self.module.with_id(170, self.bool_ty, &[element, index]);
                mirror = self.module.with_id(166, self.bool_ty, &[mirror, selected]);
                has_mirror = true;
            }
            // LOD derivatives must come from the original guest coordinates.
            // Border filtering remains in the host sampler after this transform.
            if has_mirror {
                if let Some((dx, dy)) = gradients {
                    let zero = self.fconst(0f32.to_bits());
                    let negative = self.module.with_id(184, self.bool_ty, &[*coordinate, zero]);
                    let reflect = self.module.with_id(167, self.bool_ty, &[mirror, negative]);
                    *dx = self.native_reflect_gradient(*dx, dimensions, axis, reflect);
                    *dy = self.native_reflect_gradient(*dy, dimensions, axis, reflect);
                }
                let absolute = self.module.ext(self.float_ty, self.glsl, 4, &[*coordinate]);
                *coordinate =
                    self.module
                        .with_id(169, self.float_ty, &[mirror, absolute, *coordinate]);
            }
        }
    }

    fn native_reflect_gradient(
        &mut self,
        gradient: u32,
        dimensions: usize,
        axis: usize,
        reflect: u32,
    ) -> u32 {
        let component = if dimensions == 1 {
            gradient
        } else {
            self.module
                .with_id(81, self.float_ty, &[gradient, axis as u32])
        };
        let negative = self.module.with_id(127, self.float_ty, &[component]);
        let component = self
            .module
            .with_id(169, self.float_ty, &[reflect, negative, component]);
        if dimensions == 1 {
            component
        } else {
            let ty = self.module.type_vector(self.float_ty, dimensions as u32);
            self.module
                .with_id(82, ty, &[component, gradient, axis as u32])
        }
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
            self.module.with_id(80, ty, values)
        }
    }

    pub(super) fn native_gradient(
        &mut self,
        word: Word,
        image: &Declaration,
        sampled: u32,
        sampler: &SamplerBinding,
        sampler_element: u32,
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
            let layer = self.module.with_id(199, self.uint_ty, &[packed, mask]);
            values.push(self.module.with_id(112, self.float_ty, &[layer]));
        }
        let x = [
            self.native_float_register(b),
            self.native_float_register(b + 1),
        ];
        let y = [
            self.native_float_register(b + 2),
            self.native_float_register(b + 3),
        ];
        let dx = self.native_float_coordinate(&x);
        let dy = self.native_float_coordinate(&y);
        let mut gradients = Some((dx, dy));
        self.native_sampler_coordinates(
            &mut values,
            image,
            sampler,
            sampler_element,
            &mut gradients,
        );
        let (dx, dy) = gradients.unwrap();
        let coordinate = self.native_float_coordinate(&values);
        let ty = self.module.type_vector(image.scalar, 4);
        let result = self
            .module
            .with_id(88, ty, &[sampled, coordinate, 4, dx, dy]);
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
        let result = self.module.with_id(105, self.vec2, &[sampled, coordinate]);
        let mut values = Vec::new();
        for component in 0..2 {
            if word.bits(72, 4) & (1 << component) == 0 {
                continue;
            }
            // Ampere reports clamped/unclamped in the opposite GLSL order.
            let value = self
                .module
                .with_id(81, self.float_ty, &[result, component ^ 1]);
            let scale = self.fconst(256f32.to_bits());
            let value = self.module.fmul(self.float_ty, value, scale);
            let value = self.module.with_id(110, self.int_ty, &[value]);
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
        sampler: &SamplerBinding,
        sampler_element: u32,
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
            let layer = self.module.with_id(112, self.float_ty, &[layer]);
            coordinate = vec![
                self.native_float_register(a + 1),
                self.native_float_register(b),
                layer,
            ];
        }
        self.native_sampler_coordinates(
            &mut coordinate,
            image,
            sampler,
            sampler_element,
            &mut None,
        );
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
            let mut arguments = vec![sampled, coordinate, reference];
            if offset_mode != 0 {
                self.module.capability_raw(25); // ImageGatherExtended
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
                let x = self
                    .module
                    .with_id(202, self.int_ty, &[packed, start_x, width]);
                let y = self
                    .module
                    .with_id(202, self.int_ty, &[packed, start_y, width]);
                let ty = self.module.type_vector(self.int_ty, 2);
                let offset = self.module.with_id(80, ty, &[x, y]);
                arguments.extend([16, offset]);
            }
            results.push(
                self.module
                    .with_id(if depth { 97 } else { 96 }, ty, &arguments),
            );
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
            let value = self.module.with_id(81, scalar, &[result, component]);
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
            let value = self.module.with_id(81, image.scalar, &[result, component]);
            values.push(if image.binding.component == Scalar::Uint {
                value
            } else {
                self.bitcast(self.uint_ty, value)
            });
        }
        values
    }
}
