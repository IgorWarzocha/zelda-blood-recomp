//! Typed texel fetches, size queries, storage-image access and register results.
use super::images::Declaration;
use super::*;
use crate::instruction::Word;
use rspirv2::core::operands::{Capability, Decoration};
use rspirv2::core::{inst::OpImageWrite, operands::ImageOperands};
use rspirv2::operand::IdRef;

impl Gen {
    pub(super) fn native_image_operation(&mut self, word: Word) -> Result<(), Error> {
        let site = self.native.as_ref().unwrap().site;
        let use_ = crate::analysis::image_use(word, site).unwrap();
        let non_uniform = !self.native_image_handle_uniform(use_);
        let handle = self.native_image_handle(use_);
        let key = if use_.kind == ImageKind::Sampled {
            let mask = self.uconst(0xfffff);
            spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, handle, mask)
        } else {
            handle
        };
        if let Ok(row) = self
            .native
            .as_ref()
            .unwrap()
            .metadata_queries
            .binary_search(&site)
        {
            self.native_query_lod0(word, handle, key, row);
            return Ok(());
        }
        let mut candidates: Vec<_> = self
            .native
            .as_ref()
            .unwrap()
            .images
            .iter()
            .filter(|i| i.binding.instructions.contains(&site))
            .cloned()
            .collect();
        candidates.sort_by_key(|i| i.binding.depth);
        let fault_reporting = self.native_fault_reporting();
        let count_candidates = candidates.len();
        let mut merges = Vec::with_capacity(count_candidates);
        for (index, image) in candidates.into_iter().enumerate() {
            let element = self.native_image_element(image.lookup, key);
            let count = self.uconst(if image.lookup.runtime() {
                u32::MAX
            } else {
                image.binding.count
            });
            let valid = spv_binary!(self.module, OpULessThan, self.bool_ty, element, count);
            let last_without_fault = !fault_reporting && index + 1 == count_candidates;
            let body = self.module.id();
            let merge = self.module.id();
            let miss = if last_without_fault {
                merge
            } else {
                self.module.id()
            };
            self.module.selection_merge(merge);
            self.module.branch_cond(valid, body, miss);
            self.module.label_id(body);
            match word.opcode() {
                0x593 | 0x59f => {
                    let element = if image.binding.count == 1 {
                        self.zero
                    } else {
                        element
                    };
                    let atomic_non_uniform = non_uniform
                        && image.binding.count != 1
                        && self.uint_literal(element).is_none();
                    if atomic_non_uniform {
                        self.module.decorate(element, Decoration::NonUniform);
                    }
                    let pointer =
                        self.module
                            .access_chain(image.pointer, image.variable, &[element]);
                    if atomic_non_uniform {
                        self.module.decorate(pointer, Decoration::NonUniform);
                    }
                    self.native_surface_atomic(word, &image, pointer)?;
                }
                _ => {
                    let descriptor = self.native_descriptor(
                        image.variable,
                        image.pointer,
                        image.image,
                        element,
                        image.binding.count,
                        non_uniform,
                    );
                    match word.opcode() {
                        0xb6f | 0x370 => self.native_image_query(word, &image, descriptor)?,
                        0xb97 | 0xb9b => self.native_surface(word, &image, descriptor)?,
                        _ => self.native_fetch(word, &image, descriptor)?,
                    }
                }
            }
            self.module.branch(merge);
            if last_without_fault {
                self.module.label_id(merge);
            } else {
                self.module.label_id(miss);
                merges.push(merge);
            }
        }
        if fault_reporting {
            self.native_image_fault(handle, use_.access);
        }
        for merge in merges.into_iter().rev() {
            self.module.branch(merge);
            self.module.label_id(merge);
        }
        Ok(())
    }

    fn native_query_lod0(&mut self, word: Word, handle: u32, key: u32, _row: usize) {
        let table = self.native_root64(ROOT_TIC_META_WORD);
        let zero = self.native_u64(0);
        let table_present = spv_binary!(self.module, OpINotEqual, self.bool_ty, table, zero);
        let count = self.native_root32(ROOT_IMAGE_POOL_COUNT_WORD);
        let in_range = spv_binary!(self.module, OpULessThan, self.bool_ty, key, count);
        let present = spv_binary!(
            self.module,
            OpLogicalAnd,
            self.bool_ty,
            table_present,
            in_range
        );
        let entry = self.module.current_block();
        let named = self.module.id();
        let body = self.module.id();
        let finish = self.module.id();
        let joined = self.module.id();
        self.module.selection_merge(joined);
        self.module.branch_cond(present, named, joined);
        self.module.label_id(named);
        let ty = self.native.as_ref().unwrap().uint64;
        let wide = self.native_widen(key);
        let shift = self.native_u64(4);
        let byte = spv_shift!(self.module, OpShiftLeftLogical, ty, wide, shift);
        let address = self.native_add(table, byte);
        let tag = self.native_metadata32(address);
        let one = self.uconst(1);
        let bit = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, tag, one);
        let matches = spv_binary!(self.module, OpINotEqual, self.bool_ty, bit, self.zero);
        self.module.selection_merge(finish);
        self.module.branch_cond(matches, body, finish);
        self.module.label_id(body);
        let mut values = Vec::new();
        for component in 0..3 {
            if word.bits(72, 4) & (1 << component) == 0 {
                continue;
            }
            let byte = self.native_u64((component + 1) * 4);
            let at = self.native_add(address, byte);
            values.push(self.native_metadata32(at));
        }
        self.native_texture_results(word, &values);
        self.module.branch(finish);
        self.module.label_id(finish);
        self.module.branch(joined);
        self.module.label_id(joined);
        if self.native_fault_reporting() {
            let matched = spv_result!(
                self.module,
                OpPhi,
                self.bool_ty,
                pair_id_ref_id_ref: [
                    (IdRef::from(self.false_id), IdRef::from(entry)),
                    (IdRef::from(matches), IdRef::from(finish)),
                ]
                .into_iter()
                .collect()
            );
            let fault = self.module.id();
            let merge = self.module.id();
            self.module.selection_merge(merge);
            self.module.branch_cond(matched, merge, fault);
            self.module.label_id(fault);
            self.native_image_fault(handle, ACCESS_READ);
            self.module.branch(merge);
            self.module.label_id(merge);
        }
    }

    fn native_coordinate(&mut self, values: &[u32]) -> u32 {
        if values.len() == 1 {
            values[0]
        } else {
            let ty = self.module.type_vector(self.int_ty, values.len() as u32);
            self.module.construct(ty, values)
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
        self.module.capability(Capability::ImageQuery); // ImageQuery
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
            spv_result!(self.module, OpImageQuerySizeLod, ty, image: IdRef::from(descriptor), level_of_detail: IdRef::from(level))
        } else {
            spv_result!(self.module, OpImageQuerySize, ty, image: IdRef::from(descriptor))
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
                    self.module.extract(self.uint_ty, query, component)
                }
            } else if component == 3 && has_level {
                spv_result!(self.module, OpImageQueryLevels, self.uint_ty, image: IdRef::from(descriptor))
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
        // Dimension 2 is a 1D array (NAK ImageDim). Its coordinate is x, then layer.
        let one_d_array =
            dim == 2 && image.binding.shape == ImageShape::D1 && image.binding.arrayed;
        if image.binding.kind != ImageKind::Storage
            || (dim == 2 && !one_d_array)
            || dim > 5
            || image.binding.multisampled
        {
            return Err(self.native_mode(word));
        }
        let dimensions = if one_d_array || dim == 3 {
            2
        } else if dim >= 4 {
            3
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
        let image_operands = self.vulkan_memory_model.then(|| {
            // NonPrivateTexel: ordered by explicit barriers.
            let mut access = ImageOperands::new();
            access.set_non_private_texel(true);
            access
        });
        if store {
            // A partial typed-image write preserves the other components.
            // NVN format/channel semantics require an image read, never zeros.
            let previous = if mask != 15 {
                Some(
                    spv_result!(self.module, OpImageRead, ty, image: IdRef::from(descriptor), coordinate: IdRef::from(coordinate), image_operands: image_operands.clone()),
                )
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
                        .extract(image.scalar, previous.unwrap(), component)
                };
                values.push(value);
            }
            let value = self.module.construct(ty, &values);
            self.module.emit(OpImageWrite {
                image: IdRef::from(descriptor),
                coordinate: IdRef::from(coordinate),
                texel: IdRef::from(value),
                image_operands,
            });
        } else {
            let result = spv_result!(self.module, OpImageRead, ty, image: IdRef::from(descriptor), coordinate: IdRef::from(coordinate), image_operands: image_operands);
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
                    let value = self
                        .module
                        .extract(image.scalar, result, u32::from(selector - 2));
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
        let mut image_operands = None;
        if ms {
            let sample = self.reg((base_b + u32::from(dim == 5)).min(255) as u8);
            image_operands
                .get_or_insert_with(ImageOperands::new)
                .set_sample(Some(IdRef::from(sample)));
        } else if image.binding.shape != ImageShape::Buffer {
            let value = if level {
                self.reg((base_b + u32::from(dim == 5)).min(255) as u8)
            } else {
                self.zero
            };
            image_operands
                .get_or_insert_with(ImageOperands::new)
                .set_lod(Some(IdRef::from(value)));
        }
        if offset {
            if ms || dim != 1 {
                return Err(self.native_mode(word));
            }
            self.native_offset_operand(true)?;
            let packed = self.reg((base_b + u32::from(level)).min(255) as u8);
            let packed = self.bitcast(self.int_ty, packed);
            let width = self.uconst(4);
            let mut components = Vec::new();
            for i in 0..2 {
                let start = self.uconst(i * 4);
                components.push(
                    spv_result!(self.module, OpBitFieldSExtract, self.int_ty, base: IdRef::from(packed), offset: IdRef::from(start), count: IdRef::from(width)),
                );
            }
            let off = self.native_coordinate(&components);
            image_operands
                .get_or_insert_with(ImageOperands::new)
                .set_offset(Some(IdRef::from(off)));
        }
        let ty = self.module.type_vector(image.scalar, 4);
        let result = spv_result!(self.module, OpImageFetch, ty, image: IdRef::from(descriptor), coordinate: IdRef::from(coordinate), image_operands: image_operands);
        let values = self.native_image_components(word, image, result);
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
                let vector = self.module.construct(self.vec2, &[low, high]);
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
