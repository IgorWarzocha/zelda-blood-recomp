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

mod mapping;
pub(super) use mapping::Mapping;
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
