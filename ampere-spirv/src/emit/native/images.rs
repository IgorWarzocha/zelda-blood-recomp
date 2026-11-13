//! Typed native descriptor declarations and guest-handle directory access.
use super::*;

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
    pub(super) fn native_offset_operand(&mut self, maintenance8: bool) -> Result<(), Error> {
        let native = self.native.as_ref().unwrap();
        if maintenance8 && !native.dynamic_texture_offsets {
            return Err(Error::DynamicTextureOffset {
                index: native.site as usize / 16,
            });
        }
        // Offset requires ImageGatherExtended even on non-gather instructions.
        // Vulkan maintenance8 permits those additional sample/fetch uses.
        self.module.capability_raw(25);
        Ok(())
    }

    pub(super) fn native_image_handle(&mut self, usage: ImageUse) -> u32 {
        match usage.handle {
            ImageHandle::Constant { bank, byte } => {
                let bank = self.uconst(u32::from(bank));
                let byte = self.uconst(byte);
                self.native_cbuf(bank, byte, usage.instruction)
            }
            ImageHandle::Register { index, uniform } => {
                if uniform {
                    self.native_uniform(u32::from(index))
                } else {
                    self.reg(index)
                }
            }
        }
    }

    /// Binary search the sorted (binding, guest handle) directory. A lookup
    /// itself is speculative: callers fault only after all typed groups miss.
    pub(super) fn native_image_element(&mut self, binding: u32, handle: u32) -> u32 {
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

    pub(super) fn native_descriptor(
        &mut self,
        variable: u32,
        pointer: u32,
        ty: u32,
        element: u32,
    ) -> u32 {
        self.module.decorate(element, 5300, &[]);
        let pointer = self.module.access_chain(pointer, variable, &[element]);
        self.module.decorate(pointer, 5300, &[]);
        let descriptor = self.module.load(ty, pointer);
        self.module.decorate(descriptor, 5300, &[]);
        descriptor
    }

    pub(super) fn native_image_fault(&mut self, handle: u32, access: u32) {
        let address = self.native_widen(handle);
        let site = self.native.as_ref().unwrap().site;
        self.native_fault(address, 4, access | ACCESS_IMAGE, site);
    }
}
