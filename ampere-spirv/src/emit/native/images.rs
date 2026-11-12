//! Typed native descriptors. Only an executed missing handle faults; unused
//! branches need neither dummy views nor a texture/sampler Cartesian product.
use super::*;
use crate::instruction::Word;

#[derive(Clone)]
pub(in crate::emit::native) struct Declaration {
    pub binding: ImageBinding,
    pub variable: u32,
    pub image: u32,
    pub pointer: u32,
    pub scalar: u32,
}

#[derive(Clone)]
pub(super) struct Sampler {
    pub binding: SamplerBinding,
    pub variable: u32,
    pub ty: u32,
    pub pointer: u32,
}

pub(super) fn declare(
    module: &mut Module,
    spec: &Specialization,
    uint: u32,
) -> (Vec<Declaration>, Vec<Sampler>) {
    if !spec.images.is_empty() || !spec.samplers.is_empty() {
        module.extension("SPV_EXT_descriptor_indexing");
        module.capability_raw(5301); // ShaderNonUniform
    }
    let mut images = Vec::new();
    for binding in &spec.images {
        let buffer = binding.shape == ImageShape::Buffer;
        let storage = binding.kind == ImageKind::Storage;
        module.capability_raw(match (buffer, storage) {
            (false, false) => 5307,
            (false, true) => 5309,
            (true, false) => 5311,
            (true, true) => 5312,
        });
        if storage {
            module.capability_raw(49);
            module.capability_raw(55);
            module.capability_raw(56);
        }
        if binding.shape == ImageShape::D1 {
            module.capability_raw(if storage { 44 } else { 43 });
        }
        if buffer {
            module.capability_raw(if storage { 47 } else { 46 });
        }
        if binding.shape == ImageShape::Cube && binding.arrayed {
            module.capability_raw(45);
        }
        if binding.multisampled && binding.arrayed {
            module.capability_raw(48);
        }
        let scalar = match binding.component {
            Scalar::Float => module.type_float(),
            Scalar::Sint => module.type_int(32, 1),
            Scalar::Uint => uint,
        };
        let dim = match binding.shape {
            ImageShape::D1 => 0,
            ImageShape::D2 => 1,
            ImageShape::D3 => 2,
            ImageShape::Cube => 3,
            ImageShape::Buffer => 5,
        };
        let image = module.native_image_type(
            scalar,
            dim,
            binding.depth,
            binding.arrayed,
            binding.multisampled,
            storage,
            if storage {
                match binding.format {
                    98 => 33,
                    99 => 24,
                    _ => 0,
                }
            } else {
                0
            },
        );
        let count = module.constant(uint, binding.count);
        let array = module.type_array(image, count);
        let array_pointer = module.type_pointer(0, array);
        let variable = module.variable(array_pointer, 0);
        module.decorate(variable, 34, &[0]);
        module.decorate(variable, 33, &[binding.binding]);
        let pointer = module.type_pointer(0, image);
        images.push(Declaration {
            binding: binding.clone(),
            variable,
            image,
            pointer,
            scalar,
        });
    }
    let mut samplers = Vec::new();
    for binding in &spec.samplers {
        module.capability_raw(5307);
        let ty = module.type_sampler();
        let count = module.constant(uint, binding.count);
        let array = module.type_array(ty, count);
        let array_pointer = module.type_pointer(0, array);
        let variable = module.variable(array_pointer, 0);
        module.decorate(variable, 34, &[0]);
        module.decorate(variable, 33, &[binding.binding]);
        let pointer = module.type_pointer(0, ty);
        samplers.push(Sampler {
            binding: binding.clone(),
            variable,
            ty,
            pointer,
        });
    }
    (images, samplers)
}

impl Gen {
    pub(super) fn native_image_operation(&mut self, word: Word) -> Result<(), Error> {
        let site = self.native.as_ref().unwrap().site;
        let use_ = crate::analysis::image_use(word, site).unwrap();
        let handle = match use_.handle {
            ImageHandle::Constant { bank, byte } => {
                let bank = self.uconst(u32::from(bank));
                let byte = self.uconst(byte);
                self.native_cbuf(bank, byte, site)
            }
            ImageHandle::Register { index, uniform } => {
                if uniform {
                    self.native_uniform(u32::from(index))
                } else {
                    self.reg(index)
                }
            }
        };
        let key = if use_.kind == ImageKind::Sampled {
            let mask = self.uconst(0xfffff);
            self.module.with_id(199, self.uint_ty, &[handle, mask])
        } else {
            handle
        };
        let candidates: Vec<_> = self
            .native
            .as_ref()
            .unwrap()
            .images
            .iter()
            .filter(|i| i.binding.instructions.contains(&site))
            .cloned()
            .collect();
        let mut matched = self.false_id;
        for image in candidates {
            let element = self.native_image_element(image.binding.binding, key);
            let count = self.uconst(image.binding.count);
            let valid = self.module.with_id(176, self.bool_ty, &[element, count]);
            matched = self.module.with_id(166, self.bool_ty, &[matched, valid]);
            let body = self.module.id();
            let merge = self.module.id();
            self.module.selection_merge(merge);
            self.module.branch_cond(valid, body, merge);
            self.module.label_id(body);
            let descriptor =
                self.native_descriptor(image.variable, image.pointer, image.image, element);
            match word.opcode() {
                0x593 | 0x59f => {
                    let pointer =
                        self.module
                            .access_chain(image.pointer, image.variable, &[element]);
                    self.module.decorate(pointer, 5300, &[]);
                    self.native_surface_atomic(word, &image, pointer)?;
                }
                0xb6f | 0x370 => self.native_image_query(word, &image, descriptor)?,
                0xb97 | 0xb9b => self.native_surface(word, &image, descriptor)?,
                _ => self.native_fetch(word, &image, descriptor)?,
            }
            self.module.branch(merge);
            self.module.label_id(merge);
        }
        let fault = self.module.id();
        let merge = self.module.id();
        self.module.selection_merge(merge);
        self.module.branch_cond(matched, merge, fault);
        self.module.label_id(fault);
        self.native_image_fault(handle, use_.access);
        self.module.branch(merge);
        self.module.label_id(merge);
        Ok(())
    }

    fn native_coordinate(&mut self, values: &[u32]) -> u32 {
        if values.len() == 1 {
            values[0]
        } else {
            let ty = self.module.type_vector(self.int_ty, values.len() as u32);
            self.module.with_id(80, ty, values)
        }
    }

    fn native_image_query(
        &mut self,
        word: Word,
        image: &Declaration,
        descriptor: u32,
    ) -> Result<(), Error> {
        // TXQ has a query encoding, not TEX dimension bits. The actual typed
        // descriptor supplies dimensionality; unknown query modes must not be
        // emitted as an apparently successful size query.
        if word.bits(59, 5) != u32::from(word.opcode() == 0x370)
            || word.bits(76, 14) != 0
            || word.bits(91, 1) != 0
            || word.bits(72, 4) == 0
            || image.binding.kind != ImageKind::Sampled
        {
            return Err(self.native_mode(word));
        }
        self.module.capability_raw(50); // ImageQuery
        let dimensions = match image.binding.shape {
            ImageShape::D1 | ImageShape::Buffer => 1,
            ImageShape::D2 | ImageShape::Cube => 2,
            ImageShape::D3 => 3,
        } + u32::from(image.binding.arrayed);
        let ty = if dimensions == 1 {
            self.uint_ty
        } else {
            self.module.type_vector(self.uint_ty, dimensions)
        };
        let has_level = !image.binding.multisampled
            && image.binding.shape != ImageShape::Buffer
            && image.binding.kind == ImageKind::Sampled;
        let query = if has_level {
            let register = word.bits(24, 8) + u32::from(word.opcode() == 0x370);
            let level = self.reg(register.min(255) as u8);
            self.module.with_id(103, ty, &[descriptor, level])
        } else {
            self.module.with_id(104, ty, &[descriptor])
        };
        let mut values = Vec::new();
        for component in 0..4 {
            if word.bits(72, 4) & (1 << component) == 0 {
                continue;
            }
            let value = if component < dimensions {
                if dimensions == 1 {
                    query
                } else {
                    self.module.with_id(81, self.uint_ty, &[query, component])
                }
            } else if component == 3 && has_level {
                self.module.with_id(106, self.uint_ty, &[descriptor])
            } else {
                self.one
            };
            values.push(value);
        }
        self.native_texture_results(word, &values);
        Ok(())
    }

    fn native_surface(
        &mut self,
        word: Word,
        image: &Declaration,
        descriptor: u32,
    ) -> Result<(), Error> {
        let store = word.opcode() == 0xb9b;
        let dim = word.bits(61, 3);
        if image.binding.kind != ImageKind::Storage
            || dim == 2
            || dim > 5
            || image.binding.multisampled
        {
            return Err(self.native_mode(word));
        }
        let dimensions = if dim >= 4 {
            3
        } else if dim == 3 {
            2
        } else {
            1
        };
        let base = word.bits(24, 8);
        let mut values = Vec::new();
        for i in 0..dimensions {
            let v = self.reg((base + i).min(255) as u8);
            values.push(self.bitcast(self.int_ty, v));
        }
        // Surface array addresses are x,y,layer (unlike TEX's layer,x,y).
        let coordinate = self.native_coordinate(&values);
        let ty = self.module.type_vector(image.scalar, 4);
        let mask = word.bits(72, 4);
        if store {
            // A partial typed-image write preserves the other components.
            // NVN format/channel semantics require an image read, never zeros.
            let previous = if mask != 15 {
                Some(self.module.with_id(98, ty, &[descriptor, coordinate]))
            } else {
                None
            };
            let mut values = Vec::new();
            let mut source = word.bits(32, 8);
            for component in 0..4 {
                let value = if mask & (1 << component) != 0 {
                    let value = self.reg(source.min(255) as u8);
                    source += 1;
                    if image.binding.component == Scalar::Uint {
                        value
                    } else {
                        self.bitcast(image.scalar, value)
                    }
                } else {
                    self.module
                        .with_id(81, image.scalar, &[previous.unwrap(), component])
                };
                values.push(value);
            }
            let value = self.module.with_id(80, ty, &values);
            self.module.code(99, &[descriptor, coordinate, value]);
        } else {
            let result = self.module.with_id(98, ty, &[descriptor, coordinate]);
            let values = self.native_image_components(word, image, result);
            // SULD has one contiguous destination, not TEX's second pair.
            let base = word.bits(16, 8);
            for (i, value) in values.into_iter().enumerate() {
                if base + (i as u32) < 255 {
                    self.module.store(self.regs[base as usize + i], value);
                }
            }
        }
        Ok(())
    }

    fn native_image_components(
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
            let selector = if image.binding.shape == ImageShape::Buffer {
                image.binding.texel_swizzle[component as usize]
            } else {
                component as u8 + 2
            };
            let value = match selector {
                0 => self.zero,
                1 => {
                    if image.binding.component == Scalar::Float {
                        self.uconst(1f32.to_bits())
                    } else {
                        self.one
                    }
                }
                _ => {
                    let value =
                        self.module
                            .with_id(81, image.scalar, &[result, u32::from(selector - 2)]);
                    if image.binding.component == Scalar::Uint {
                        value
                    } else {
                        self.bitcast(self.uint_ty, value)
                    }
                }
            };
            values.push(value);
        }
        values
    }

    fn native_fetch(
        &mut self,
        word: Word,
        image: &Declaration,
        descriptor: u32,
    ) -> Result<(), Error> {
        let dim = word.bits(61, 3);
        let base_a = word.bits(24, 8);
        let base_b = word.bits(32, 8);
        let level = word.bits(87, 3) == 3;
        let offset = word.bits(76, 1) != 0;
        let ms = word.bits(78, 1) != 0;
        if image.binding.kind != ImageKind::Sampled
            || !matches!(dim, 0 | 1 | 2 | 5)
            || ms != image.binding.multisampled
        {
            return Err(self.native_mode(word));
        }
        let mut registers = if word.opcode() == 0x367 {
            let count = if dim == 0 {
                1
            } else if dim == 1 {
                2
            } else {
                3
            };
            let in_a = (count + 1u32).div_ceil(2);
            (0..count)
                .map(|i| {
                    if i < in_a {
                        base_a + i
                    } else {
                        base_b + i - in_a
                    }
                })
                .collect::<Vec<_>>()
        } else if ms {
            if dim == 5 {
                vec![base_a, base_a + 1, base_b]
            } else {
                vec![base_a, base_a + 1]
            }
        } else if level || offset {
            if dim == 5 {
                vec![base_a, base_a + 1, base_b]
            } else if dim == 0 {
                vec![base_a]
            } else {
                vec![base_a, base_a + 1]
            }
        } else {
            match dim {
                0 => vec![base_a],
                1 => vec![base_a, base_b],
                _ => vec![base_a, base_a + 1, base_b],
            }
        };
        if dim == 5 && !ms {
            let layer = registers.remove(0);
            registers.push(layer);
        }
        let coordinates: Vec<_> = registers
            .iter()
            .map(|&r| {
                let v = self.reg(r.min(255) as u8);
                self.bitcast(self.int_ty, v)
            })
            .collect();
        let coordinate = self.native_coordinate(&coordinates);
        let mut arguments = vec![descriptor, coordinate];
        let mut flags = 0;
        let mut extra = Vec::new();
        if ms {
            flags |= 64;
            extra.push(self.reg((base_b + u32::from(dim == 5)).min(255) as u8));
        } else if image.binding.shape != ImageShape::Buffer {
            flags |= 2;
            let value = if level {
                self.reg((base_b + u32::from(dim == 5)).min(255) as u8)
            } else {
                self.zero
            };
            extra.push(value);
        }
        if offset {
            if ms || dim != 1 {
                return Err(self.native_mode(word));
            }
            let packed = self.reg((base_b + u32::from(level)).min(255) as u8);
            let packed = self.bitcast(self.int_ty, packed);
            let width = self.uconst(4);
            let mut components = Vec::new();
            for i in 0..2 {
                let start = self.uconst(i * 4);
                components.push(
                    self.module
                        .with_id(202, self.int_ty, &[packed, start, width]),
                );
            }
            let off = self.native_coordinate(&components);
            flags |= 16;
            extra.push(off);
        }
        if flags != 0 {
            arguments.push(flags);
            arguments.extend(extra);
        }
        let ty = self.module.type_vector(image.scalar, 4);
        let result = self.module.with_id(95, ty, &arguments);
        let values = self.native_image_components(word, image, result);
        self.native_texture_results(word, &values);
        Ok(())
    }

    /// Binary search the sorted (binding, guest handle) directory. A lookup
    /// itself is speculative: callers fault only after all typed groups miss.
    fn native_image_element(&mut self, binding: u32, handle: u32) -> u32 {
        let n = self.native.as_ref().unwrap();
        let (lo, hi, result) = (n.lo, n.hi, n.cb_result);
        let count = self.native_root32(2);
        let directory = self.native_root64(ROOT_IMAGES_WORD);
        let absent = self.uconst(u32::MAX);
        let requested_binding = self.uconst(binding);
        self.module.store(lo, self.zero);
        self.module.store(hi, count);
        self.module.store(result, absent);
        let head = self.module.id();
        let body = self.module.id();
        let next = self.module.id();
        let done = self.module.id();
        self.module.branch(head);
        self.module.label_id(head);
        let low = self.module.load(self.uint_ty, lo);
        let high = self.module.load(self.uint_ty, hi);
        let more = self.module.with_id(176, self.bool_ty, &[low, high]);
        self.module.loop_merge(done, next);
        self.module.branch_cond(more, body, done);
        self.module.label_id(body);
        let sum = self.module.with_id(128, self.uint_ty, &[low, high]);
        let middle = self.module.with_id(194, self.uint_ty, &[sum, self.one]);
        let four = self.uconst(4);
        let byte = self.module.with_id(196, self.uint_ty, &[middle, four]);
        let byte = self.native_widen(byte);
        let address = self.native_add(directory, byte);
        let key = self.native_read32(address);
        let four = self.native_u64(4);
        let at = self.native_add(address, four);
        let group = self.native_read32(at);
        let same_group = self
            .module
            .with_id(170, self.bool_ty, &[group, requested_binding]);
        let group_before = self
            .module
            .with_id(176, self.bool_ty, &[group, requested_binding]);
        let key_before = self.module.with_id(176, self.bool_ty, &[key, handle]);
        let key_before = self
            .module
            .with_id(167, self.bool_ty, &[same_group, key_before]);
        let before = self
            .module
            .with_id(166, self.bool_ty, &[group_before, key_before]);
        let key_equal = self.module.with_id(170, self.bool_ty, &[key, handle]);
        let found = self
            .module
            .with_id(167, self.bool_ty, &[same_group, key_equal]);
        let eight = self.native_u64(8);
        let at = self.native_add(address, eight);
        let element = self.native_read32(at);
        let old = self.module.load(self.uint_ty, result);
        let selected = self
            .module
            .with_id(169, self.uint_ty, &[found, element, old]);
        self.module.store(result, selected);
        let plus_one = self.module.with_id(128, self.uint_ty, &[middle, self.one]);
        let new_low = self
            .module
            .with_id(169, self.uint_ty, &[before, plus_one, low]);
        let new_high = self
            .module
            .with_id(169, self.uint_ty, &[before, high, middle]);
        // Found entries terminate without a second directory search.
        let new_low = self
            .module
            .with_id(169, self.uint_ty, &[found, new_high, new_low]);
        self.module.store(lo, new_low);
        self.module.store(hi, new_high);
        self.module.branch(next);
        self.module.label_id(next);
        self.module.branch(head);
        self.module.label_id(done);
        self.module.load(self.uint_ty, result)
    }

    fn native_descriptor(&mut self, variable: u32, pointer: u32, ty: u32, element: u32) -> u32 {
        self.module.decorate(element, 5300, &[]);
        let pointer = self.module.access_chain(pointer, variable, &[element]);
        self.module.decorate(pointer, 5300, &[]);
        let descriptor = self.module.load(ty, pointer);
        self.module.decorate(descriptor, 5300, &[]);
        descriptor
    }

    fn native_image_fault(&mut self, handle: u32, access: u32) {
        let address = self.native_widen(handle);
        let site = self.native.as_ref().unwrap().site;
        self.native_fault(address, 4, access | ACCESS_IMAGE, site);
    }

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
        let handle = match use_.handle {
            ImageHandle::Constant { bank, byte } => {
                let bank = self.uconst(u32::from(bank));
                let byte = self.uconst(byte);
                self.native_cbuf(bank, byte, use_.instruction)
            }
            ImageHandle::Register { index, uniform } => {
                if uniform {
                    self.native_uniform(u32::from(index))
                } else {
                    self.reg(index)
                }
            }
        };
        let mask = self.uconst(0xfffff);
        let texture = self.module.with_id(199, self.uint_ty, &[handle, mask]);
        let shift = self.uconst(20);
        let sampler_handle = self.module.with_id(194, self.uint_ty, &[handle, shift]);
        let n = self.native.as_ref().unwrap();
        let candidates: Vec<_> = n
            .images
            .iter()
            .filter(|i| i.binding.instructions.contains(&use_.instruction))
            .cloned()
            .collect();
        let samplers = n.samplers.clone();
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
        let mut matched = self.false_id;
        for image in candidates {
            if image.binding.kind != ImageKind::Sampled
                || image.binding.multisampled
                || image.binding.shape == ImageShape::Buffer
                || !self.native_texture_type_matches(word, &image)
            {
                // A bindless directory contains real, differently typed
                // alternatives. Only a compatible executed selection matches;
                // an unsupported selection reaches the fault below.
                continue;
            }
            let element = self.native_image_element(image.binding.binding, texture);
            let count = self.uconst(image.binding.count);
            let image_valid = self.module.with_id(176, self.bool_ty, &[element, count]);
            for sampler in &samplers {
                let sampler_element =
                    self.native_image_element(sampler.binding.binding, sampler_handle);
                let count = self.uconst(sampler.binding.count);
                let sampler_valid =
                    self.module
                        .with_id(176, self.bool_ty, &[sampler_element, count]);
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
                let image_id =
                    self.native_descriptor(image.variable, image.pointer, image.image, element);
                let sampler_id = self.native_descriptor(
                    sampler.variable,
                    sampler.pointer,
                    sampler.ty,
                    sampler_element,
                );
                let sampled_type = self.module.type_sampled_image(image.image);
                let sampled = self
                    .module
                    .with_id(86, sampled_type, &[image_id, sampler_id]);
                self.module.decorate(sampled, 5300, &[]);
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

    fn native_texture_type_matches(&self, word: Word, image: &Declaration) -> bool {
        let array = word.bits(61, 3) == 5;
        let comparison = word.bits(78, 1) != 0;
        match word.opcode() {
            0xb6c | 0xf6c => {
                image.binding.shape == ImageShape::D2 && image.binding.arrayed == array
            }
            0xb69 | 0xf69 | 0x36a => !image.binding.arrayed,
            0xb63 | 0xf63 => {
                image.binding.shape == ImageShape::D2
                    && image.binding.arrayed == array
                    && (!comparison || image.binding.depth)
            }
            _ => !comparison || image.binding.depth,
        }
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
            self.module.capability_raw(25); // ImageGatherExtended permits dynamic offsets.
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

    pub(in crate::emit::native) fn native_texture_results(&mut self, word: Word, values: &[u32]) {
        let destinations = crate::texture::destinations(word, values.len());
        if word.bits(79, 1) != 0 {
            for (destination, pair) in destinations.into_iter().zip(values.chunks(2)) {
                let low = self.bitcast(self.float_ty, pair[0]);
                let high = if pair.len() > 1 {
                    self.bitcast(self.float_ty, pair[1])
                } else {
                    let zero = self.zero;
                    self.bitcast(self.float_ty, zero)
                };
                let vector = self.module.with_id(80, self.vec2, &[low, high]);
                let packed = self.module.ext(self.uint_ty, self.glsl, 58, &[vector]);
                if destination != 255 {
                    self.module.store(self.regs[destination as usize], packed);
                }
            }
        } else {
            for (destination, &value) in destinations.into_iter().zip(values) {
                if destination < 255 {
                    self.module.store(self.regs[destination as usize], value);
                }
            }
        }
    }
}
