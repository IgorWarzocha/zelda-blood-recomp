//! Executed sampler compatibility faults and mirror coordinate transforms.
use super::*;
use rspirv2::operand::{IdRef, LiteralInteger};

impl Gen {
    pub(in crate::emit::native) fn native_sampler_supported(
        &mut self,
        word: Word,
        image: &Declaration,
        policy: Policy,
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
        let axes = (1 << dimensions) - 1;
        if (policy.legacy_axes | if offset { policy.mirror_axes } else { 0 }) & axes == 0 {
            return self.true_id;
        }
        // Legacy clamp needs filter-aware edges. Mirror offsets precede
        // wrapping. Neither operation is expressed by the installed sampler.
        let mask = self.uconst((axes << 16) | if offset { axes << 20 } else { 0 });
        let invalid = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, policy.bits, mask);
        let supported = spv_binary!(self.module, OpIEqual, self.bool_ty, invalid, self.zero);
        if !self.native_fault_reporting() {
            return supported;
        }
        let invalid = spv_unary!(self.module, OpLogicalNot, self.bool_ty, supported);
        let executed = spv_binary!(
            self.module,
            OpLogicalAnd,
            self.bool_ty,
            directory_valid,
            invalid
        );
        let fault = self.module.id();
        let merge = self.module.id();
        self.module.selection_merge(merge);
        self.module.branch_cond(executed, fault, merge);
        self.module.label_id(fault);
        // Shifting drops the internal high flags and retains the original raw
        // S/T/R diagnostic bits in precisely their previous positions.
        let shift = self.uconst(SAMPLER_WRAP_SHIFT);
        let raw = spv_shift!(
            self.module,
            OpShiftLeftLogical,
            self.uint_ty,
            policy.bits,
            shift
        );
        let base = self.uconst(ACCESS_READ | ACCESS_IMAGE | ACCESS_SAMPLER_WRAP);
        let access = spv_binary!(self.module, OpBitwiseOr, self.uint_ty, raw, base);
        let address = self.native_widen(sampler_handle);
        let site = self.native.as_ref().unwrap().site;
        self.native_fault_access(address, 4, access, site);
        self.module.branch(merge);
        self.module.label_id(merge);
        supported
    }

    pub(in crate::emit::native) fn native_sampler_coordinates(
        &mut self,
        coordinates: &mut [u32],
        image: &Declaration,
        policy: Policy,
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
            if policy.mirror_axes & (1 << axis) == 0 {
                continue;
            }
            let mask = self.uconst(1 << (20 + axis));
            let selected = spv_binary!(self.module, OpBitwiseAnd, self.uint_ty, policy.bits, mask);
            let mirror = spv_binary!(self.module, OpINotEqual, self.bool_ty, selected, self.zero);
            // LOD derivatives must come from the original guest coordinates.
            // Border filtering remains in the host sampler after this transform.
            if let Some((dx, dy)) = gradients {
                let zero = self.fconst(0f32.to_bits());
                let negative =
                    spv_binary!(self.module, OpFOrdLessThan, self.bool_ty, *coordinate, zero);
                let reflect =
                    spv_binary!(self.module, OpLogicalAnd, self.bool_ty, mirror, negative);
                *dx = self.native_reflect_gradient(*dx, dimensions, axis, reflect);
                *dy = self.native_reflect_gradient(*dy, dimensions, axis, reflect);
            }
            let absolute = self.module.ext(self.float_ty, self.glsl, 4, &[*coordinate]);
            *coordinate = self
                .module
                .select(self.float_ty, mirror, absolute, *coordinate);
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
            self.module.extract(self.float_ty, gradient, axis as u32)
        };
        let negative = spv_unary!(self.module, OpFNegate, self.float_ty, component);
        let component = self
            .module
            .select(self.float_ty, reflect, negative, component);
        if dimensions == 1 {
            component
        } else {
            let ty = self.module.type_vector(self.float_ty, dimensions as u32);
            spv_result!(self.module, OpCompositeInsert, ty, object: IdRef::from(component), composite: IdRef::from(gradient), indexes: [LiteralInteger(axis as u32)].into_iter().collect())
        }
    }
}
