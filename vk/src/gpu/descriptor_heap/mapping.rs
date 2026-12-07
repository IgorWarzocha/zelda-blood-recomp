//! Vulkan descriptor binding mappings. Both constructors keep chains and
//! embedded samplers null; mapping data matches the registry C ABI.
use super::{Error, Properties, c_void, tag, vk};

#[repr(C)]
#[derive(Clone, Copy)]
pub(in crate::gpu) struct IndirectIndex {
    heap_offset: u32,
    push_offset: u32,
    address_offset: u32,
    heap_index_stride: u32,
    heap_array_stride: u32,
    embedded_sampler: *const vk::SamplerCreateInfo<'static>,
    combined_index: vk::Bool32,
    sampler_offset: u32,
    sampler_push_offset: u32,
    sampler_address_offset: u32,
    sampler_index_stride: u32,
    sampler_array_stride: u32,
}
#[repr(C)]
#[derive(Clone, Copy)]
struct IndirectIndexArray {
    heap_offset: u32,
    push_offset: u32,
    address_offset: u32,
    heap_index_stride: u32,
    embedded_sampler: *const vk::SamplerCreateInfo<'static>,
    combined_index: vk::Bool32,
    sampler_offset: u32,
    sampler_push_offset: u32,
    sampler_address_offset: u32,
    sampler_index_stride: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ConstantOffset {
    heap_offset: u32,
    heap_array_stride: u32,
    embedded_sampler: *const vk::SamplerCreateInfo<'static>,
    sampler_heap_offset: u32,
    sampler_heap_array_stride: u32,
}
#[repr(C)]
#[derive(Clone, Copy)]
union MappingData {
    indirect: IndirectIndex,
    array: IndirectIndexArray,
    constant: ConstantOffset,
    storage: [u64; 7],
}
#[repr(C)]
#[derive(Clone, Copy)]
pub(in crate::gpu) struct Mapping {
    s_type: vk::StructureType,
    p_next: *const c_void,
    set: u32,
    binding: u32,
    count: u32,
    resource_mask: u32,
    source: i32,
    data: MappingData,
}
// The only constructor keeps both p_next and the embedded sampler null.
unsafe impl Send for Mapping {}
unsafe impl Sync for Mapping {}

impl Mapping {
    pub(in crate::gpu) fn indirect_at(
        binding: u32,
        kind: vk::DescriptorType,
        push_offset: u32,
        record: u32,
        props: &Properties,
    ) -> Result<Self, Error> {
        let (mask, stride) = match kind {
            vk::DescriptorType::UNIFORM_BUFFER => (1 << 5, props.buffer_size),
            vk::DescriptorType::STORAGE_BUFFER => ((1 << 6) | (1 << 7), props.buffer_size),
            vk::DescriptorType::SAMPLER => (1, props.sampler_size),
            vk::DescriptorType::SAMPLED_IMAGE => ((1 << 1) | (1 << 2), props.image_size),
            vk::DescriptorType::UNIFORM_TEXEL_BUFFER => ((1 << 1) | (1 << 2), props.image_size),
            vk::DescriptorType::STORAGE_TEXEL_BUFFER => ((1 << 2) | (1 << 3), props.image_size),
            vk::DescriptorType::STORAGE_IMAGE => ((1 << 2) | (1 << 3), props.image_size),
            vk::DescriptorType::COMBINED_IMAGE_SAMPLER => (1 << 4, props.image_size),
            _ => return Err(Error::Unsupported),
        };
        Ok(Self {
            s_type: tag(5),
            p_next: std::ptr::null(),
            set: 0,
            binding,
            count: 1,
            resource_mask: mask,
            source: 2,
            data: MappingData {
                indirect: IndirectIndex {
                    heap_offset: 0,
                    push_offset,
                    address_offset: record,
                    heap_index_stride: 1,
                    heap_array_stride: stride.try_into().map_err(|_| Error::Unsupported)?,
                    embedded_sampler: std::ptr::null(),
                    combined_index: 0,
                    sampler_offset: 0,
                    sampler_push_offset: push_offset,
                    sampler_address_offset: record.checked_add(4).ok_or(Error::Memory)?,
                    sampler_index_stride: 1,
                    sampler_array_stride: props
                        .sampler_size
                        .try_into()
                        .map_err(|_| Error::Unsupported)?,
                },
            },
        })
    }
}
impl Mapping {
    /// One immutable ordinal array per binding. Its entries are byte offsets
    /// into the device-owned heap, so unrelated descriptor targets never move.
    pub(in crate::gpu) fn indirect_array(
        binding: u32,
        kind: vk::DescriptorType,
        push_offset: u32,
        props: &Properties,
    ) -> Result<Self, Error> {
        // This ABI lends one immutable offset per element. Combined image and
        // sampler values require two independently owned index words.
        if kind == vk::DescriptorType::COMBINED_IMAGE_SAMPLER {
            return Err(Error::Unsupported);
        }
        let mut mapping = Self::indirect_at(binding, kind, push_offset, 0, props)?;
        mapping.source = 3;
        mapping.data = MappingData {
            array: IndirectIndexArray {
                heap_offset: 0,
                push_offset,
                address_offset: 0,
                heap_index_stride: 1,
                embedded_sampler: std::ptr::null(),
                combined_index: 0,
                sampler_offset: 0,
                sampler_push_offset: push_offset,
                sampler_address_offset: 0,
                sampler_index_stride: 1,
            },
        };
        Ok(mapping)
    }

    /// Shader index `i` selects heap byte `heap_offset + i * stride`.
    pub(in crate::gpu) fn constant_offset(
        binding: u32,
        kind: vk::DescriptorType,
        heap_offset: u32,
        stride: u32,
    ) -> Result<Self, Error> {
        let mask = match kind {
            vk::DescriptorType::SAMPLER => 1,
            vk::DescriptorType::SAMPLED_IMAGE | vk::DescriptorType::UNIFORM_TEXEL_BUFFER => {
                (1 << 1) | (1 << 2)
            }
            vk::DescriptorType::STORAGE_TEXEL_BUFFER | vk::DescriptorType::STORAGE_IMAGE => {
                (1 << 2) | (1 << 3)
            }
            _ => return Err(Error::Unsupported),
        };
        Ok(Self {
            s_type: tag(5),
            p_next: std::ptr::null(),
            set: 0,
            binding,
            count: 1,
            resource_mask: mask,
            source: 0,
            data: MappingData {
                constant: ConstantOffset {
                    heap_offset,
                    heap_array_stride: stride,
                    embedded_sampler: std::ptr::null(),
                    sampler_heap_offset: 0,
                    sampler_heap_array_stride: 0,
                },
            },
        })
    }
}
