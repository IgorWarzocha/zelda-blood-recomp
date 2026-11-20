//! VK_EXT_descriptor_heap ABI (registry revision 1). Ash's pinned Vulkan 1.3
//! bindings predate it; these owned definitions mirror the Vulkan registry.
//! Existing SPIR-V bindings map to heaps without a shader/compiler ABI change.
use crate::Error;
use ash::vk;
use std::ffi::c_void;

pub(super) const NAME: &std::ffi::CStr = c"VK_EXT_descriptor_heap";
pub(super) const PIPELINE_FLAG: u64 = 1 << 36;
pub(super) const BUFFER_USAGE: vk::BufferUsageFlags = vk::BufferUsageFlags::from_raw(1 << 28);

/// Negotiated descriptor alignment is at most eight bytes. Typed storage keeps
/// every host descriptor destination aligned, including null-resource writes.
#[derive(Clone, Debug)]
pub(super) struct Bytes(Vec<u64>, usize);
impl Bytes {
    pub(super) fn new(size: u64) -> Result<Self, Error> {
        let size = usize::try_from(size).map_err(|_| Error::Memory)?;
        Ok(Self(
            vec![0; size.checked_add(7).ok_or(Error::Memory)? / 8],
            size,
        ))
    }
    pub(super) fn as_slice(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.0.as_ptr().cast(), self.1) }
    }
    pub(super) fn as_mut_slice(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.0.as_mut_ptr().cast(), self.1) }
    }
}
const fn tag(offset: i32) -> vk::StructureType {
    vk::StructureType::from_raw(1_000_135_000 + offset)
}

#[repr(C)]
pub(super) struct Features {
    pub s_type: vk::StructureType,
    pub p_next: *mut c_void,
    pub descriptor_heap: vk::Bool32,
    pub capture_replay: vk::Bool32,
}
impl Default for Features {
    fn default() -> Self {
        Self {
            s_type: tag(9),
            p_next: std::ptr::null_mut(),
            descriptor_heap: 0,
            capture_replay: 0,
        }
    }
}
unsafe impl vk::TaggedStructure for Features {
    const STRUCTURE_TYPE: vk::StructureType = tag(9);
}
unsafe impl vk::ExtendsPhysicalDeviceFeatures2 for Features {}
unsafe impl vk::ExtendsDeviceCreateInfo for Features {}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Properties {
    pub s_type: vk::StructureType,
    pub p_next: *mut c_void,
    pub sampler_alignment: u64,
    pub resource_alignment: u64,
    pub max_sampler_size: u64,
    pub max_resource_size: u64,
    pub sampler_reserved: u64,
    pub sampler_reserved_embedded: u64,
    pub resource_reserved: u64,
    pub sampler_size: u64,
    pub image_size: u64,
    pub buffer_size: u64,
    pub sampler_descriptor_alignment: u64,
    pub image_descriptor_alignment: u64,
    pub buffer_descriptor_alignment: u64,
    pub max_push_data: u64,
    pub image_capture_replay_size: usize,
    pub max_embedded_samplers: u32,
    pub ycbcr_count: u32,
    pub sparse: vk::Bool32,
    pub protected: vk::Bool32,
}
impl Default for Properties {
    fn default() -> Self {
        Self {
            s_type: tag(8),
            ..unsafe { std::mem::zeroed() }
        }
    }
}
unsafe impl vk::TaggedStructure for Properties {
    const STRUCTURE_TYPE: vk::StructureType = tag(8);
}
unsafe impl vk::ExtendsPhysicalDeviceProperties2 for Properties {}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct HostRange {
    pub address: *mut c_void,
    pub size: usize,
}
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct AddressRange {
    pub address: u64,
    pub size: u64,
}
#[repr(C)]
pub(super) struct BindInfo {
    s_type: vk::StructureType,
    p_next: *const c_void,
    range: AddressRange,
    reserved_offset: u64,
    reserved_size: u64,
}
#[repr(C)]
struct PushInfo {
    s_type: vk::StructureType,
    p_next: *const c_void,
    offset: u32,
    data: HostRange,
}
#[repr(C)]
pub(super) struct ImageInfo<'a> {
    s_type: vk::StructureType,
    p_next: *const c_void,
    view: *const vk::ImageViewCreateInfo<'a>,
    layout: vk::ImageLayout,
}
impl<'a> ImageInfo<'a> {
    pub(super) fn new(view: &'a vk::ImageViewCreateInfo<'a>, layout: vk::ImageLayout) -> Self {
        Self {
            s_type: tag(1),
            p_next: std::ptr::null(),
            view,
            layout,
        }
    }
}
#[repr(C)]
pub(super) struct TexelInfo {
    s_type: vk::StructureType,
    p_next: *const c_void,
    format: vk::Format,
    range: AddressRange,
}
impl TexelInfo {
    pub(super) fn new(format: vk::Format, address: u64, size: u64) -> Self {
        Self {
            s_type: tag(0),
            p_next: std::ptr::null(),
            format,
            range: AddressRange { address, size },
        }
    }
}
#[repr(C)]
pub(super) struct ResourceInfo {
    s_type: vk::StructureType,
    p_next: *const c_void,
    kind: vk::DescriptorType,
    data: *const c_void,
}
impl ResourceInfo {
    pub(super) fn new<T>(kind: vk::DescriptorType, data: *const T) -> Self {
        Self {
            s_type: tag(2),
            p_next: std::ptr::null(),
            kind,
            data: data.cast(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct IndirectIndex {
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
union MappingData {
    indirect: IndirectIndex,
    storage: [u64; 7],
}
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Mapping {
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
    /// Each stage has one root address in push data. Each canonical binding
    /// reads a resource/sampler byte offset from its immutable per-draw table.
    pub(super) fn indirect(
        binding: u32,
        kind: vk::DescriptorType,
        push_offset: u32,
        props: &Properties,
    ) -> Result<Self, Error> {
        let record = binding.checked_mul(8).ok_or(Error::Memory)?;
        Self::indirect_at(binding, kind, push_offset, record, props)
    }

    pub(super) fn indirect_at(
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
#[repr(C)]
pub(super) struct MappingInfo {
    s_type: vk::StructureType,
    p_next: *const c_void,
    count: u32,
    mappings: *const Mapping,
}
impl MappingInfo {
    pub(super) fn new(mappings: &[Mapping]) -> Self {
        Self {
            s_type: tag(6),
            p_next: std::ptr::null(),
            count: mappings.len() as u32,
            mappings: mappings.as_ptr(),
        }
    }
}
unsafe impl vk::TaggedStructure for MappingInfo {
    const STRUCTURE_TYPE: vk::StructureType = tag(6);
}
unsafe impl vk::ExtendsPipelineShaderStageCreateInfo for MappingInfo {}

type WriteResources =
    unsafe extern "system" fn(vk::Device, u32, *const ResourceInfo, *const HostRange) -> vk::Result;
type WriteSamplers = unsafe extern "system" fn(
    vk::Device,
    u32,
    *const vk::SamplerCreateInfo<'_>,
    *const HostRange,
) -> vk::Result;
type Bind = unsafe extern "system" fn(vk::CommandBuffer, *const BindInfo);
type Push = unsafe extern "system" fn(vk::CommandBuffer, *const PushInfo);

pub(super) struct Heap {
    pub properties: Properties,
    write_resources: WriteResources,
    write_samplers: WriteSamplers,
    bind_resources: Bind,
    bind_samplers: Bind,
    push: Push,
}
// Properties.p_next is always null after the synchronous physical-device query.
unsafe impl Send for Heap {}
unsafe impl Sync for Heap {}
impl Heap {
    pub(super) fn load(
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
        device: &ash::Device,
    ) -> Result<Self, Error> {
        let mut properties = Properties::default();
        unsafe {
            instance.get_physical_device_properties2(
                physical,
                &mut vk::PhysicalDeviceProperties2::default().push_next(&mut properties),
            );
        }
        properties.p_next = std::ptr::null_mut();
        if properties.max_push_data < 32
            || ![
                properties.sampler_alignment,
                properties.resource_alignment,
                properties.sampler_descriptor_alignment,
                properties.image_descriptor_alignment,
                properties.buffer_descriptor_alignment,
            ]
            .into_iter()
            .all(u64::is_power_of_two)
            || [
                properties.sampler_size,
                properties.image_size,
                properties.buffer_size,
            ]
            .contains(&0)
        {
            return Err(Error::Unsupported);
        }
        macro_rules! load {
            ($name:literal, $ty:ty) => {{
                let function = unsafe {
                    instance
                        .get_device_proc_addr(device.handle(), concat!($name, "\0").as_ptr().cast())
                }
                .ok_or(Error::Unsupported)?;
                unsafe { std::mem::transmute::<unsafe extern "system" fn(), $ty>(function) }
            }};
        }
        Ok(Self {
            properties,
            write_resources: load!("vkWriteResourceDescriptorsEXT", WriteResources),
            write_samplers: load!("vkWriteSamplerDescriptorsEXT", WriteSamplers),
            bind_resources: load!("vkCmdBindResourceHeapEXT", Bind),
            bind_samplers: load!("vkCmdBindSamplerHeapEXT", Bind),
            push: load!("vkCmdPushDataEXT", Push),
        })
    }
    pub(super) fn resource(
        &self,
        device: &ash::Device,
        info: &ResourceInfo,
        bytes: &mut [u8],
    ) -> Result<(), Error> {
        let range = HostRange {
            address: bytes.as_mut_ptr().cast(),
            size: bytes.len(),
        };
        unsafe { (self.write_resources)(device.handle(), 1, info, &range) }
            .result()
            .map_err(|_| Error::Unsupported)
    }
    pub(super) fn sampler(
        &self,
        device: &ash::Device,
        info: &vk::SamplerCreateInfo<'_>,
        bytes: &mut [u8],
    ) -> Result<(), Error> {
        let range = HostRange {
            address: bytes.as_mut_ptr().cast(),
            size: bytes.len(),
        };
        unsafe { (self.write_samplers)(device.handle(), 1, info, &range) }
            .result()
            .map_err(|_| Error::Unsupported)
    }
    pub(super) unsafe fn bind(
        &self,
        command: vk::CommandBuffer,
        resource: AddressRange,
        sampler: AddressRange,
        push_offset: u32,
        roots: &[u64],
    ) {
        unsafe {
            self.bind_ranges(command, Some(resource), Some(sampler));
            self.push_data(
                command,
                push_offset,
                std::slice::from_raw_parts(roots.as_ptr().cast(), std::mem::size_of_val(roots)),
            );
        }
    }

    pub(super) unsafe fn bind_ranges(
        &self,
        command: vk::CommandBuffer,
        resource: Option<AddressRange>,
        sampler: Option<AddressRange>,
    ) {
        for (bind, range, reserved_size) in [
            (
                self.bind_resources,
                resource,
                self.properties.resource_reserved,
            ),
            (
                self.bind_samplers,
                sampler,
                self.properties.sampler_reserved,
            ),
        ] {
            if let Some(range) = range {
                let info = BindInfo {
                    s_type: tag(3),
                    p_next: std::ptr::null(),
                    range,
                    reserved_offset: 0,
                    reserved_size,
                };
                unsafe { bind(command, &info) };
            }
        }
    }

    pub(super) unsafe fn push_data(&self, command: vk::CommandBuffer, offset: u32, bytes: &[u8]) {
        let info = PushInfo {
            s_type: tag(4),
            p_next: std::ptr::null(),
            offset,
            data: HostRange {
                address: bytes.as_ptr().cast_mut().cast(),
                size: bytes.len(),
            },
        };
        unsafe {
            (self.push)(command, &info);
        }
    }
}
