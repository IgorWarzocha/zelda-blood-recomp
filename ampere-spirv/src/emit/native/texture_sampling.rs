//! Sampled texture dispatch and ordinary TEX sampling with native LOD operands.
use super::images::Declaration;
use super::sampling::Policy;
use super::*;
use crate::instruction::Word;
use rspirv2::core::operands::Decoration;
use rspirv2::core::operands::ImageOperands;
use rspirv2::operand::IdRef;

impl Gen {
    pub(super) fn native_texture(
        &mut self,
        word: Word,
        c2_handle: Option<u32>,
    ) -> Result<(), Error> {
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
        let non_uniform = !self.native_image_handle_uniform(use_);
        let handle = c2_handle.unwrap_or_else(|| self.native_image_handle(use_));
        let mask = self.uconst(0xfffff);
        let texture = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, handle, mask);
        let shift = self.uconst(20);
        let sampler_handle = spv_shift!(
            self.module,
            OpShiftRightLogical,
            self.uint_ty,
            handle,
            shift
        );
        let n = self.native.as_ref().unwrap();
        let mut candidates: Vec<_> = n
            .images
            .iter()
            .filter(|i| {
                i.binding.instructions.contains(&use_.instruction)
                    && use_.accepts_binding(&i.binding)
            })
            .cloned()
            .collect();
        candidates.sort_by_key(|i| i.binding.depth);
        // Runtime TIC tags do not distinguish depth. For ordinary TEX the
        // same float slice therefore wins or misses identically on both
        // arms. Keep the first match and any intervening integer choice.
        if ordinary
            && !use_.comparison
            && let [sampler] = n.samplers.as_slice()
            && sampler.lookup.runtime()
            && let [first, .., last] = candidates.as_slice()
            && first.lookup.runtime()
            && last.lookup.runtime()
            && !first.binding.depth
            && last.binding.depth
            && first.binding.component == Scalar::Float
            && last.binding.component == Scalar::Float
            && first.binding.shape == last.binding.shape
            && first.binding.arrayed == last.binding.arrayed
        {
            candidates.pop();
        }
        let samplers = if candidates.is_empty() {
            Vec::new()
        } else {
            n.samplers.clone()
        };
        let immutable_handle = matches!(
            use_.handle,
            ImageHandle::Constant { bank, byte }
                if usize::from(bank) < CBUF_COUNT && byte.is_multiple_of(4)
                    && n.readonly_constant_banks & (1u32 << bank) != 0
        );
        // The structured fragment prefix admits the original derivative
        // group, including helpers. A fixed read of private bank bytes and
        // immutable directory metadata returns the same handles, ordinals,
        // and guard decisions for that group across all candidate classes,
        // even on a missing row, so OpImageSampleImplicitLod is dynamically
        // uniform inside the matching candidate branch.
        let implicit = ordinary
            && (lod_mode == 0 || (lod_mode == 2 && operands.lod.is_some()))
            && self.fragment_uniform_entry
            && word.predicate() == 7
            && immutable_handle
            && !candidates.is_empty()
            && samplers.len() == 1
            && operands.offset.is_none()
            && operands.reference.is_none()
            && samplers[0]
                .binding
                .address_modes
                .iter()
                .flatten()
                .all(|&mode| matches!(mode, 1 | 3 | 5 | 6 | 7));
        // Derivatives belong to the guest quad, not a descriptor's divergent
        // type-dispatch branch. Compute them before any directory selection.
        let gradients = if ordinary
            && self.stage == Stage::Fragment
            && matches!(lod_mode, 0 | 2 | 6)
            && !implicit
        {
            Some(self.native_sample_gradients(word, &operands))
        } else {
            None
        };
        // Sampler selection is independent of the image type group. Keep the
        // resulting SSA values while each group performs its own access checks.
        let samplers: Vec<_> = samplers
            .into_iter()
            .map(|sampler| {
                let element = self.native_image_element(sampler.lookup, sampler_handle);
                let count = self.uconst(sampler.descriptor_count);
                let valid = spv_binary!(self.module, OpULessThan, self.bool_ty, element, count);
                let policy = self.native_sampler_policy(&sampler.binding, element);
                (sampler, element, valid, policy)
            })
            .collect();
        let fault_reporting = self.native_fault_reporting();
        if samplers.len() == 1 && !candidates.is_empty() {
            // Fast short-circuiting else-if chain: a texture handle belongs to
            // at most one image binding class, so stop after the first match
            // instead of running directory lookups for remaining classes.
            let (sampler, sampler_element, sampler_valid, policy) = &samplers[0];
            let (sampler_element, sampler_valid, policy) =
                (*sampler_element, *sampler_valid, *policy);
            let offset = if matches!(word.opcode(), 0xb63 | 0xf63) {
                word.bits(76, 2) != 0
            } else {
                operands.offset.is_some()
            };
            let count_candidates = candidates.len();
            let mut merges = Vec::with_capacity(count_candidates);
            for (index, image) in candidates.into_iter().enumerate() {
                let element = self.native_image_element(image.lookup, texture);
                let count = self.uconst(if image.lookup.runtime() {
                    u32::MAX
                } else {
                    image.binding.count
                });
                let image_valid =
                    spv_binary!(self.module, OpULessThan, self.bool_ty, element, count);
                let directory_valid = spv_binary!(
                    self.module,
                    OpLogicalAnd,
                    self.bool_ty,
                    image_valid,
                    sampler_valid
                );
                let last_without_fault = !fault_reporting && index + 1 == count_candidates;
                let hit = self.module.id();
                let merge = self.module.id();
                let miss = if last_without_fault {
                    merge
                } else {
                    self.module.id()
                };
                self.module.selection_merge(merge);
                self.module.branch_cond(directory_valid, hit, miss);
                self.module.label_id(hit);
                let supported = self.native_sampler_supported(
                    word,
                    &image,
                    policy,
                    offset,
                    self.true_id,
                    sampler_handle,
                );
                let hit_done = if supported == self.true_id {
                    None
                } else {
                    let run_body = self.module.id();
                    let hit_done = self.module.id();
                    self.module.selection_merge(hit_done);
                    self.module.branch_cond(supported, run_body, hit_done);
                    self.module.label_id(run_body);
                    Some(hit_done)
                };
                let image_id = self.native_descriptor(
                    image.variable,
                    image.pointer,
                    image.image,
                    element,
                    image.binding.count,
                    non_uniform,
                );
                let sampler_element = if sampler.lookup.runtime() {
                    let kind = self.uconst(u32::from(image.binding.component != Scalar::Float));
                    spv_binary!(self.module, OpIAdd, self.uint_ty, sampler_element, kind)
                } else if sampler.numeric == SamplerNumeric::Mixed {
                    let two = self.uconst(2);
                    let base = spv_binary!(self.module, OpIMul, self.uint_ty, sampler_element, two);
                    let kind = self.uconst(u32::from(image.binding.component != Scalar::Float));
                    spv_binary!(self.module, OpIAdd, self.uint_ty, base, kind)
                } else {
                    sampler_element
                };
                let sampler_id = self.native_descriptor(
                    sampler.variable,
                    sampler.pointer,
                    sampler.ty,
                    sampler_element,
                    sampler.physical_count,
                    non_uniform,
                );
                let sampled_type = self.module.type_sampled_image(image.image);
                let sampled = spv_result!(self.module, OpSampledImage, sampled_type, image: IdRef::from(image_id), sampler: IdRef::from(sampler_id));
                if non_uniform && (image.binding.count != 1 || sampler.physical_count != 1) {
                    self.module.decorate(sampled, Decoration::NonUniform);
                }
                match word.opcode() {
                    0xb63 | 0xf63 => self.native_gather(word, &image, sampled, policy)?,
                    0xb69 | 0xf69 | 0x36a => self.native_query_lod(word, &image, sampled)?,
                    0xb6c | 0xf6c => self.native_gradient(word, &image, sampled, policy)?,
                    _ => self.native_sample(word, &operands, &image, sampled, gradients, policy)?,
                }
                if let Some(hit_done) = hit_done {
                    self.module.branch(hit_done);
                    self.module.label_id(hit_done);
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
                self.native_image_fault(handle, ACCESS_READ);
            }
            for merge in merges.into_iter().rev() {
                self.module.branch(merge);
                self.module.label_id(merge);
            }
            return Ok(());
        }
        let total_pairs = candidates.len() * samplers.len();
        let mut pair_index = 0usize;
        let mut merges = Vec::with_capacity(total_pairs);
        for image in candidates {
            let element = self.native_image_element(image.lookup, texture);
            let count = self.uconst(if image.lookup.runtime() {
                u32::MAX
            } else {
                image.binding.count
            });
            let image_valid = spv_binary!(self.module, OpULessThan, self.bool_ty, element, count);
            for (sampler, sampler_element, sampler_valid, policy) in &samplers {
                let (sampler_element, sampler_valid) = (*sampler_element, *sampler_valid);
                let offset = if matches!(word.opcode(), 0xb63 | 0xf63) {
                    word.bits(76, 2) != 0
                } else {
                    operands.offset.is_some()
                };
                let directory_valid = spv_binary!(
                    self.module,
                    OpLogicalAnd,
                    self.bool_ty,
                    image_valid,
                    sampler_valid
                );
                let last_without_fault = !fault_reporting && pair_index + 1 == total_pairs;
                pair_index += 1;
                let hit = self.module.id();
                let merge = self.module.id();
                let miss = if last_without_fault {
                    merge
                } else {
                    self.module.id()
                };
                self.module.selection_merge(merge);
                self.module.branch_cond(directory_valid, hit, miss);
                self.module.label_id(hit);
                let supported = self.native_sampler_supported(
                    word,
                    &image,
                    *policy,
                    offset,
                    self.true_id,
                    sampler_handle,
                );
                let hit_done = if supported == self.true_id {
                    None
                } else {
                    let run_body = self.module.id();
                    let hit_done = self.module.id();
                    self.module.selection_merge(hit_done);
                    self.module.branch_cond(supported, run_body, hit_done);
                    self.module.label_id(run_body);
                    Some(hit_done)
                };
                let image_id = self.native_descriptor(
                    image.variable,
                    image.pointer,
                    image.image,
                    element,
                    image.binding.count,
                    non_uniform,
                );
                let sampler_element = if sampler.lookup.runtime() {
                    let kind = self.uconst(u32::from(image.binding.component != Scalar::Float));
                    spv_binary!(self.module, OpIAdd, self.uint_ty, sampler_element, kind)
                } else if sampler.numeric == SamplerNumeric::Mixed {
                    let two = self.uconst(2);
                    let base = spv_binary!(self.module, OpIMul, self.uint_ty, sampler_element, two);
                    let kind = self.uconst(u32::from(image.binding.component != Scalar::Float));
                    spv_binary!(self.module, OpIAdd, self.uint_ty, base, kind)
                } else {
                    sampler_element
                };
                let sampler_id = self.native_descriptor(
                    sampler.variable,
                    sampler.pointer,
                    sampler.ty,
                    sampler_element,
                    sampler.physical_count,
                    non_uniform,
                );
                let sampled_type = self.module.type_sampled_image(image.image);
                let sampled = spv_result!(self.module, OpSampledImage, sampled_type, image: IdRef::from(image_id), sampler: IdRef::from(sampler_id));
                if non_uniform && (image.binding.count != 1 || sampler.physical_count != 1) {
                    self.module.decorate(sampled, Decoration::NonUniform);
                }
                match word.opcode() {
                    0xb63 | 0xf63 => self.native_gather(word, &image, sampled, *policy)?,
                    0xb69 | 0xf69 | 0x36a => self.native_query_lod(word, &image, sampled)?,
                    0xb6c | 0xf6c => self.native_gradient(word, &image, sampled, *policy)?,
                    _ => {
                        self.native_sample(word, &operands, &image, sampled, gradients, *policy)?
                    }
                }
                if let Some(hit_done) = hit_done {
                    self.module.branch(hit_done);
                    self.module.label_id(hit_done);
                }
                self.module.branch(merge);
                if last_without_fault {
                    self.module.label_id(merge);
                } else {
                    self.module.label_id(miss);
                    merges.push(merge);
                }
            }
        }
        if fault_reporting {
            self.native_image_fault(handle, ACCESS_READ);
        }
        for merge in merges.into_iter().rev() {
            self.module.branch(merge);
            self.module.label_id(merge);
        }
        Ok(())
    }

    /// Only the two private handle words move together. Each TEX still owns
    /// its original coordinates, gradients, guarded TIC read and result.
    pub(in crate::emit) fn native_texture_pair(
        &mut self,
        instructions: &[Inst],
        start: usize,
    ) -> Result<bool, Error> {
        let Some(n) = &self.native else {
            return Ok(false);
        };
        if n.fault_reporting
            || n.readonly_constant_banks & n.qualified_constant_banks & (1 << 2) == 0
        {
            return Ok(false);
        }
        let candidate = |at: usize| {
            let Inst::Native { word, guard } = instructions[at] else {
                return None;
            };
            if word.opcode() != 0xb60
                || !guard.is_always()
                || !matches!(word.bits(87, 3), 0 | 1 | 3)
                || word.bits(76, 3) != 0
                || self.shared_load_barrier.contains(&at)
                || self.shared_branch_barrier.contains(&at)
            {
                return None;
            }
            let usage = crate::analysis::image_use(word, at as u32 * 16)?;
            let ImageHandle::Constant { bank: 2, byte } = usage.handle else {
                return None;
            };
            // The host may publish only Interface.constants' consumed prefix,
            // not the full C2 layout granted by the static domain.
            (byte.checked_add(4)? <= n.c2_read_prefix).then_some((word, byte))
        };
        let (Some((a, x)), Some((b, y))) = (candidate(start), candidate(start + 1)) else {
            return Ok(false);
        };
        if x == y {
            return Ok(false);
        }
        let bank = self.uconst(2);
        let offsets = [self.uconst(x), self.uconst(y)];
        if offsets
            .iter()
            .any(|&byte| self.native_cbuf_proved_offset(bank, byte, 4, 4).is_none())
        {
            return Ok(false);
        }
        let first = self.native_cbuf(bank, offsets[0], start as u32 * 16);
        let next_site = (start + 1) as u32 * 16;
        let second = self.native_cbuf(bank, offsets[1], next_site);
        self.native_texture(a, Some(first))?;
        let n = self.native.as_mut().unwrap();
        n.site = next_site;
        n.instruction = Some(b);
        self.native_texture(b, Some(second))?;
        Ok(true)
    }

    fn native_sample(
        &mut self,
        word: Word,
        operands: &crate::texture::Operands,
        image: &Declaration,
        sampled: u32,
        mut gradients: Option<(u32, u32)>,
        policy: Policy,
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
            let layer = spv_result!(self.module, OpConvertUToF, self.float_ty, unsigned_value: IdRef::from(layer));
            coordinates.remove(0);
            coordinates.push(layer);
        }
        self.native_sampler_coordinates(&mut coordinates, image, policy, &mut gradients);
        let coordinate = if coordinates.len() == 1 {
            coordinates[0]
        } else {
            let ty = self
                .module
                .type_vector(self.float_ty, coordinates.len() as u32);
            self.module.construct(ty, &coordinates)
        };
        let reference = operands.reference.map(|reference| {
            let value = self.reg(reference);
            IdRef::from(self.bitcast(self.float_ty, value))
        });
        let depth = reference.is_some();
        // Physical depth images also support ordinary, non-comparison reads.
        // Only Dref operations require a comparison-capable depth image.
        if depth && !image.binding.depth {
            return Err(self.native_mode(word));
        }
        let mode = word.bits(87, 3);
        let explicit =
            gradients.is_some() || matches!(mode, 1 | 3 | 7) || self.stage != Stage::Fragment;
        let mut image_operands = None;
        if let Some((dx, dy)) = gradients {
            image_operands
                .get_or_insert_with(ImageOperands::new)
                .set_grad(Some((IdRef::from(dx), IdRef::from(dy))));
        } else if matches!(mode, 2 | 6) {
            // Bias uses implicit fragment derivatives; explicit stages have no
            // legal derivatives and the native base level is zero.
            if self.stage != Stage::Fragment {
                return Err(self.native_mode(word));
            }
            let value = self.reg(operands.lod.unwrap());
            image_operands
                .get_or_insert_with(ImageOperands::new)
                .set_bias(Some(IdRef::from(self.bitcast(self.float_ty, value))));
        } else if explicit {
            let value = operands.lod.map(|r| self.reg(r)).unwrap_or(self.zero);
            image_operands
                .get_or_insert_with(ImageOperands::new)
                .set_lod(Some(IdRef::from(self.bitcast(self.float_ty, value))));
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
                    spv_result!(self.module, OpBitFieldSExtract, self.int_ty, base: IdRef::from(packed), offset: IdRef::from(start), count: IdRef::from(width)),
                );
            }
            let offset = if dimensions == 1 {
                offsets[0]
            } else {
                let ty = self.module.type_vector(self.int_ty, dimensions);
                self.module.construct(ty, &offsets)
            };
            image_operands
                .get_or_insert_with(ImageOperands::new)
                .set_offset(Some(IdRef::from(offset)));
        }
        let ty = if depth {
            self.float_ty
        } else {
            self.module.type_vector(image.scalar, 4)
        };
        let result = match (reference, explicit) {
            (None, false) => {
                spv_result!(self.module, OpImageSampleImplicitLod, ty, sampled_image: IdRef::from(sampled), coordinate: IdRef::from(coordinate), image_operands: image_operands)
            }
            (None, true) => {
                spv_result!(self.module, OpImageSampleExplicitLod, ty, sampled_image: IdRef::from(sampled), coordinate: IdRef::from(coordinate), image_operands: image_operands.expect("explicit sample has LOD or gradients"))
            }
            (Some(reference), false) => {
                spv_result!(self.module, OpImageSampleDrefImplicitLod, ty, sampled_image: IdRef::from(sampled), coordinate: IdRef::from(coordinate), id_ref: reference, image_operands: image_operands)
            }
            (Some(reference), true) => {
                spv_result!(self.module, OpImageSampleDrefExplicitLod, ty, sampled_image: IdRef::from(sampled), coordinate: IdRef::from(coordinate), id_ref: reference, image_operands: image_operands.expect("explicit sample has LOD or gradients"))
            }
        };
        let mut values = Vec::new();
        for component in 0..4 {
            if word.bits(72, 4) & (1 << component) == 0 {
                continue;
            }
            let value = if depth {
                result
            } else {
                self.module.extract(image.scalar, result, component)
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
