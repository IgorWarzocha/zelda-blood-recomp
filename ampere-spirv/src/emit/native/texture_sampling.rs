//! Sampled texture dispatch and ordinary TEX sampling with native LOD operands.
use super::images::Declaration;
use super::*;
use crate::instruction::Word;

impl Gen {
    pub(super) fn native_texture(&mut self, word: Word) -> Result<(), Error> {
        let operands = crate::texture::operands(word);
        let lod_mode = word.bits(87, 3);
        let ordinary = matches!(word.opcode(), 0xb60 | 0xf60 | 0x361);
        if ordinary
            && (operands.coordinates.is_empty()
                || !matches!(lod_mode, 0..=3 | 6 | 7)
                || word.bits(77, 1) != 0
                || word.bits(81, 3) != 7)
        {
            return Err(self.native_mode(word));
        }
        let use_ = crate::analysis::image_use(word, self.native.as_ref().unwrap().site).unwrap();
        let handle = self.native_image_handle(use_);
        let mask = self.uconst(0xfffff);
        let texture = self.module.with_id(199, self.uint_ty, &[handle, mask]);
        let shift = self.uconst(20);
        let sampler_handle = self.module.with_id(194, self.uint_ty, &[handle, shift]);
        let n = self.native.as_ref().unwrap();
        let candidates: Vec<_> = n
            .images
            .iter()
            .filter(|i| {
                i.binding.instructions.contains(&use_.instruction)
                    && use_.accepts_binding(&i.binding)
            })
            .cloned()
            .collect();
        let samplers = if candidates.is_empty() {
            Vec::new()
        } else {
            n.samplers.clone()
        };
        // Derivatives belong to the guest quad, not a descriptor's divergent
        // type-dispatch branch. Compute them before any directory selection.
        let gradients =
            if ordinary && self.stage == Stage::Fragment && matches!(lod_mode, 0 | 2 | 6) {
                let dimensions =
                    operands.coordinates.len() - usize::from(matches!(word.bits(61, 3), 4 | 5 | 7));
                let start = usize::from(matches!(word.bits(61, 3), 4 | 5 | 7));
                let values: Vec<_> = operands.coordinates[start..start + dimensions]
                    .iter()
                    .map(|&r| {
                        let value = self.reg(r);
                        self.bitcast(self.float_ty, value)
                    })
                    .collect();
                let ty = if dimensions == 1 {
                    self.float_ty
                } else {
                    self.module.type_vector(self.float_ty, dimensions as u32)
                };
                let coordinate = if dimensions == 1 {
                    values[0]
                } else {
                    self.module.with_id(80, ty, &values)
                };
                let mut dx = self.module.with_id(207, ty, &[coordinate]);
                let mut dy = self.module.with_id(208, ty, &[coordinate]);
                if matches!(lod_mode, 2 | 6) {
                    let bias = self.reg(operands.lod.unwrap());
                    let bias = self.bitcast(self.float_ty, bias);
                    let scale = self.module.ext(self.float_ty, self.glsl, 29, &[bias]); // Exp2
                    let scale = if dimensions == 1 {
                        scale
                    } else {
                        self.module.with_id(80, ty, &vec![scale; dimensions])
                    };
                    dx = self.module.with_id(133, ty, &[dx, scale]);
                    dy = self.module.with_id(133, ty, &[dy, scale]);
                }
                Some((dx, dy))
            } else {
                None
            };
        // Sampler selection is independent of the image type group. Keep the
        // resulting SSA values while each group performs its own access checks.
        let samplers: Vec<_> = samplers
            .into_iter()
            .map(|sampler| {
                let element = self.native_image_element(sampler.lookup, sampler_handle);
                let count = self.uconst(sampler.binding.count);
                let valid = self.module.with_id(176, self.bool_ty, &[element, count]);
                (sampler, element, valid)
            })
            .collect();
        let mut matched = self.false_id;
        for image in candidates {
            let element = self.native_image_element(image.lookup, texture);
            let count = self.uconst(image.binding.count);
            let image_valid = self.module.with_id(176, self.bool_ty, &[element, count]);
            for (sampler, sampler_element, sampler_valid) in &samplers {
                let (sampler_element, sampler_valid) = (*sampler_element, *sampler_valid);
                let offset = if matches!(word.opcode(), 0xb63 | 0xf63) {
                    word.bits(76, 2) != 0
                } else {
                    operands.offset.is_some()
                };
                let directory_valid =
                    self.module
                        .with_id(167, self.bool_ty, &[image_valid, sampler_valid]);
                matched = self
                    .module
                    .with_id(166, self.bool_ty, &[matched, directory_valid]);
                let supported = self.native_sampler_supported(
                    word,
                    &image,
                    &sampler.binding,
                    sampler_element,
                    offset,
                    directory_valid,
                    sampler_handle,
                );
                let sampler_valid =
                    self.module
                        .with_id(167, self.bool_ty, &[sampler_valid, supported]);
                let valid = self
                    .module
                    .with_id(167, self.bool_ty, &[image_valid, sampler_valid]);
                let body = self.module.id();
                let merge = self.module.id();
                self.module.selection_merge(merge);
                self.module.branch_cond(valid, body, merge);
                self.module.label_id(body);
                let image_id = self.native_descriptor(
                    image.variable,
                    image.pointer,
                    image.image,
                    element,
                    image.binding.count,
                );
                let sampler_id = self.native_descriptor(
                    sampler.variable,
                    sampler.pointer,
                    sampler.ty,
                    sampler_element,
                    sampler.binding.count,
                );
                let sampled_type = self.module.type_sampled_image(image.image);
                let sampled = self
                    .module
                    .with_id(86, sampled_type, &[image_id, sampler_id]);
                if image.binding.count != 1 || sampler.binding.count != 1 {
                    self.module.decorate(sampled, 5300, &[]);
                }
                match word.opcode() {
                    0xb63 | 0xf63 => self.native_gather(
                        word,
                        &image,
                        sampled,
                        &sampler.binding,
                        sampler_element,
                    )?,
                    0xb69 | 0xf69 | 0x36a => self.native_query_lod(word, &image, sampled)?,
                    0xb6c | 0xf6c => self.native_gradient(
                        word,
                        &image,
                        sampled,
                        &sampler.binding,
                        sampler_element,
                    )?,
                    _ => self.native_sample(
                        word,
                        &operands,
                        &image,
                        sampled,
                        gradients,
                        &sampler.binding,
                        sampler_element,
                    )?,
                }
                self.module.branch(merge);
                self.module.label_id(merge);
            }
        }
        let fault = self.module.id();
        let merge = self.module.id();
        self.module.selection_merge(merge);
        self.module.branch_cond(matched, merge, fault);
        self.module.label_id(fault);
        self.native_image_fault(handle, ACCESS_READ);
        self.module.branch(merge);
        self.module.label_id(merge);
        Ok(())
    }

    fn native_sample(
        &mut self,
        word: Word,
        operands: &crate::texture::Operands,
        image: &Declaration,
        sampled: u32,
        mut gradients: Option<(u32, u32)>,
        sampler: &SamplerBinding,
        sampler_element: u32,
    ) -> Result<(), Error> {
        let mut coordinates: Vec<_> = operands
            .coordinates
            .iter()
            .map(|&r| {
                let v = self.reg(r);
                self.bitcast(self.float_ty, v)
            })
            .collect();
        if image.binding.arrayed {
            let register = operands.coordinates[0];
            let layer = self.reg(register);
            let layer = self.module.with_id(112, self.float_ty, &[layer]);
            coordinates.remove(0);
            coordinates.push(layer);
        }
        self.native_sampler_coordinates(
            &mut coordinates,
            image,
            sampler,
            sampler_element,
            &mut gradients,
        );
        let coordinate = if coordinates.len() == 1 {
            coordinates[0]
        } else {
            let ty = self
                .module
                .type_vector(self.float_ty, coordinates.len() as u32);
            self.module.with_id(80, ty, &coordinates)
        };
        let mut arguments = vec![sampled, coordinate];
        let depth = if let Some(reference) = operands.reference {
            let value = self.reg(reference);
            arguments.push(self.bitcast(self.float_ty, value));
            true
        } else {
            false
        };
        // Physical depth images also support ordinary, non-comparison reads.
        // Only Dref operations require a comparison-capable depth image.
        if depth && !image.binding.depth {
            return Err(self.native_mode(word));
        }
        let mode = word.bits(87, 3);
        let explicit =
            gradients.is_some() || matches!(mode, 1 | 3 | 7) || self.stage != Stage::Fragment;
        let mut image_operands = 0;
        let mut extra = Vec::new();
        if let Some((dx, dy)) = gradients {
            image_operands |= 4;
            extra.extend([dx, dy]);
        } else if matches!(mode, 2 | 6) {
            // Bias uses implicit fragment derivatives; explicit stages have no
            // legal derivatives and the native base level is zero.
            if self.stage != Stage::Fragment {
                return Err(self.native_mode(word));
            }
            image_operands |= 1;
            let value = self.reg(operands.lod.unwrap());
            extra.push(self.bitcast(self.float_ty, value));
        } else if explicit {
            image_operands |= 2;
            let value = operands.lod.map(|r| self.reg(r)).unwrap_or(self.zero);
            extra.push(self.bitcast(self.float_ty, value));
        }
        if let Some(offset) = operands.offset {
            self.native_offset_operand(true)?;
            let packed = self.reg(offset);
            let dimensions = match image.binding.shape {
                ImageShape::D1 => 1,
                ImageShape::D2 => 2,
                ImageShape::D3 => 3,
                _ => return Err(self.native_mode(word)),
            };
            let mut offsets = Vec::new();
            for component in 0..dimensions {
                let packed = self.bitcast(self.int_ty, packed);
                let start = self.uconst(component * 4);
                let width = self.uconst(4);
                offsets.push(
                    self.module
                        .with_id(202, self.int_ty, &[packed, start, width]),
                );
            }
            let offset = if dimensions == 1 {
                offsets[0]
            } else {
                let ty = self.module.type_vector(self.int_ty, dimensions);
                self.module.with_id(80, ty, &offsets)
            };
            image_operands |= 16;
            extra.push(offset);
        }
        if image_operands != 0 {
            arguments.push(image_operands);
            arguments.extend(extra);
        }
        let ty = if depth {
            self.float_ty
        } else {
            self.module.type_vector(image.scalar, 4)
        };
        let opcode = match (depth, explicit) {
            (false, false) => 87,
            (false, true) => 88,
            (true, false) => 89,
            (true, true) => 90,
        };
        let result = self.module.with_id(opcode, ty, &arguments);
        let mut values = Vec::new();
        for component in 0..4 {
            if word.bits(72, 4) & (1 << component) == 0 {
                continue;
            }
            let value = if depth {
                result
            } else {
                self.module.with_id(81, image.scalar, &[result, component])
            };
            values.push(if depth || image.binding.component != Scalar::Uint {
                self.bitcast(self.uint_ty, value)
            } else {
                value
            });
        }
        self.native_texture_results(word, &values);
        Ok(())
    }
}
