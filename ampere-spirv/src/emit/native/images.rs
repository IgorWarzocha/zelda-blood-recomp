//! Typed native descriptor declarations and guest-handle directory access.
use super::*;
use rspirv2::core::operands::{Capability, Decoration, Dim, ImageFormat, StorageClass};
use rspirv2::operand::LiteralInteger;
mod cache;
mod lookup;
mod runtime;
pub(super) use cache::Cache;
pub(super) use runtime::FlatFallback;

#[derive(Clone)]
pub(in crate::emit::native) struct Declaration {
    pub binding: ImageBinding,
    pub variable: u32,
    pub image: u32,
    pub pointer: u32,
    pub scalar: u32,
    pub lookup: lookup::Range,
}

#[derive(Clone)]
pub(super) struct Sampler {
    pub binding: SamplerBinding,
    /// Runtime headers already bound each element by the real live count.
    /// MAX only rejects the absent sentinel and retains nonuniform indexing.
    pub descriptor_count: u32,
    pub physical_count: u32,
    pub numeric: SamplerNumeric,
    pub variable: u32,
    pub ty: u32,
    pub pointer: u32,
    pub lookup: lookup::Range,
}

pub(super) fn declare(
    module: &mut Module,
    spec: &Specialization,
    uint: u32,
) -> Result<(Vec<Declaration>, Vec<Sampler>), Error> {
    let ranges = lookup::ranges(spec)?;
    if !spec.images.is_empty() || !spec.samplers.is_empty() {
        module.extension("SPV_EXT_descriptor_indexing");
        module.capability(Capability::ShaderNonUniform); // ShaderNonUniform
    }
    let mut images = Vec::new();
    for binding in &spec.images {
        let buffer = binding.shape == ImageShape::Buffer;
        let storage = binding.kind == ImageKind::Storage;
        module.capability(match (buffer, storage) {
            (false, false) => Capability::SampledImageArrayNonUniformIndexing,
            (false, true) => Capability::StorageImageArrayNonUniformIndexing,
            (true, false) => Capability::UniformTexelBufferArrayNonUniformIndexing,
            (true, true) => Capability::StorageTexelBufferArrayNonUniformIndexing,
        });
        let typed_storage_image = binding.typed_storage_image();
        if binding.requires_extended_storage_formats() {
            module.capability(Capability::StorageImageExtendedFormats);
        }
        if storage && typed_storage_image.is_none() {
            module.capability(Capability::StorageImageReadWithoutFormat);
            module.capability(Capability::StorageImageWriteWithoutFormat);
        }
        if binding.shape == ImageShape::D1 {
            module.capability(if storage {
                Capability::Image1D
            } else {
                Capability::Sampled1D
            });
        }
        if buffer {
            module.capability(if storage {
                Capability::ImageBuffer
            } else {
                Capability::SampledBuffer
            });
        }
        if binding.shape == ImageShape::Cube && binding.arrayed {
            module.capability(Capability::SampledCubeArray);
        }
        if binding.multisampled && binding.arrayed {
            module.capability(Capability::ImageMSArray);
        }
        let scalar = match binding.component {
            Scalar::Float => module.type_float(),
            Scalar::Sint => module.type_int(32, 1),
            Scalar::Uint => uint,
        };
        let dim = match binding.shape {
            ImageShape::D1 => Dim::Dim1D,
            ImageShape::D2 => Dim::Dim2D,
            ImageShape::D3 => Dim::Dim3D,
            ImageShape::Cube => Dim::Cube,
            ImageShape::Buffer => Dim::Buffer,
        };
        let image = module.native_image_type(
            scalar,
            dim,
            binding.depth,
            binding.arrayed,
            binding.multisampled,
            storage,
            if storage {
                typed_storage_image.unwrap_or(match binding.format {
                    98 => ImageFormat::R32ui,
                    99 => ImageFormat::R32i,
                    _ => ImageFormat::Unknown,
                })
            } else {
                ImageFormat::Unknown
            },
        );
        let array = if binding.runtime_array(spec.runtime_sampled_images) {
            module.capability(Capability::RuntimeDescriptorArray); // RuntimeDescriptorArray
            module.type_runtime_array(image)
        } else {
            let count = module.constant(uint, binding.count);
            module.type_array(image, count)
        };
        let array_pointer = module.type_pointer(StorageClass::UniformConstant, array);
        let variable = module.variable(array_pointer, StorageClass::UniformConstant);
        module.decorate(variable, Decoration::DescriptorSet(LiteralInteger(0)));
        module.decorate(
            variable,
            Decoration::Binding(LiteralInteger(binding.binding)),
        );
        let pointer = module.type_pointer(StorageClass::UniformConstant, image);
        let mut binding = binding.clone();
        if binding.runtime_array(spec.runtime_sampled_images) {
            binding.count = RUNTIME_SAMPLED_COUNT;
        }
        let lookup = ranges[&binding.binding];
        images.push(Declaration {
            binding,
            variable,
            image,
            pointer,
            scalar,
            lookup,
        });
    }
    let mut samplers = Vec::new();
    let directory = spec.runtime_image_directory();
    let numeric = SamplerNumeric::for_images(&spec.images);
    for binding in &spec.samplers {
        module.capability(Capability::SampledImageArrayNonUniformIndexing);
        let ty = module.type_sampler();
        let runtime = binding.runtime_array(directory);
        let array = if runtime {
            module.capability(Capability::RuntimeDescriptorArray); // RuntimeDescriptorArray
            module.type_runtime_array(ty)
        } else {
            let count = module.constant(uint, numeric.physical_count(binding.count));
            module.type_array(ty, count)
        };
        let array_pointer = module.type_pointer(StorageClass::UniformConstant, array);
        let variable = module.variable(array_pointer, StorageClass::UniformConstant);
        module.decorate(variable, Decoration::DescriptorSet(LiteralInteger(0)));
        module.decorate(
            variable,
            Decoration::Binding(LiteralInteger(binding.binding)),
        );
        let pointer = module.type_pointer(StorageClass::UniformConstant, ty);
        samplers.push(Sampler {
            binding: binding.clone(),
            descriptor_count: if runtime { u32::MAX } else { binding.count },
            physical_count: if runtime {
                u32::MAX
            } else {
                numeric.physical_count(binding.count)
            },
            numeric,
            variable,
            ty,
            pointer,
            lookup: ranges[&binding.binding],
        });
    }
    Ok((images, samplers))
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
        self.module.capability(Capability::ImageGatherExtended);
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

    pub(super) fn native_image_handle_uniform(&self, usage: ImageUse) -> bool {
        match usage.handle {
            // Compile-time constant bank/byte operands read one fixed address
            // shared by every active lane in the wave (or literal 0 if OOB).
            ImageHandle::Constant { .. } => true,
            // Uniform registers are 32-lane warp-uniform on Ampere, which
            // matches subgroup uniformity when running native wave32.
            ImageHandle::Register { index, uniform } => {
                if uniform {
                    index >= 63 || self.native.as_ref().is_some_and(|n| n.warp32)
                } else {
                    index == 255
                }
            }
        }
    }

    pub(super) fn native_descriptor(
        &mut self,
        variable: u32,
        pointer: u32,
        ty: u32,
        element: u32,
        count: u32,
        non_uniform: bool,
    ) -> u32 {
        // The caller has already checked element < count. A singleton can
        // therefore use a literal index without a non-uniform descriptor path.
        let element = if count == 1 { self.zero } else { element };
        let non_uniform = non_uniform && count != 1 && self.uint_literal(element).is_none();
        if non_uniform {
            self.module.decorate(element, Decoration::NonUniform);
        }
        let pointer = self.module.access_chain(pointer, variable, &[element]);
        if non_uniform {
            self.module.decorate(pointer, Decoration::NonUniform);
        }
        let descriptor = self.module.load(ty, pointer);
        if non_uniform {
            self.module.decorate(descriptor, Decoration::NonUniform);
        }
        descriptor
    }

    pub(super) fn native_image_fault(&mut self, handle: u32, access: u32) {
        let address = self.native_widen(handle);
        let site = self.native.as_ref().unwrap().site;
        self.native_fault(address, 4, access | ACCESS_IMAGE, site);
    }
}
