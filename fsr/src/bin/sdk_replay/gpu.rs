use ash::vk;
use fsr::sdk::{SdkImage, features::{Float8, CooperativeMatrix2}};
use std::{ffi::CStr, sync::Arc};
use super::capture::Result;

pub struct Gpu {
    pub _entry: ash::Entry,
    pub instance: ash::Instance,
    pub physical: vk::PhysicalDevice,
    pub device: ash::Device,
    pub queue: vk::Queue,
    pub family: u32,
    pub memory: vk::PhysicalDeviceMemoryProperties,
}

impl Gpu {
    pub fn open() -> Result<Arc<Self>> {
        let entry = unsafe { ash::Entry::load()? };
        let application = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
        let instance = unsafe {
            entry.create_instance(&vk::InstanceCreateInfo::default().application_info(&application), None)?
        };
        let result = Self::device(&instance);
        match result {
            Ok((physical, device, family)) => {
                let memory = unsafe { instance.get_physical_device_memory_properties(physical) };
                let queue = unsafe { device.get_device_queue(family, 0) };
                Ok(Arc::new(Self { _entry: entry, instance, physical, device, queue, family, memory }))
            }
            Err(error) => {
                unsafe { instance.destroy_instance(None) };
                Err(error)
            }
        }
    }

    fn device(instance: &ash::Instance) -> Result<(vk::PhysicalDevice, ash::Device, u32)> {
        let physical = unsafe { instance.enumerate_physical_devices()? }.into_iter().find(|&p| {
            let props = unsafe { instance.get_physical_device_properties(p) };
            props.vendor_id == 0x1002 && props.device_type == vk::PhysicalDeviceType::DISCRETE_GPU
                && props.api_version >= vk::API_VERSION_1_3
        }).ok_or("replay requires a discrete AMD Vulkan 1.3 device")?;
        let props = unsafe { instance.get_physical_device_properties(physical) };
        eprintln!("SDK replay device: {}", unsafe { CStr::from_ptr(props.device_name.as_ptr()) }.to_string_lossy());
        let family = unsafe { instance.get_physical_device_queue_family_properties(physical) }
            .iter().position(|q| q.queue_count > 0 && q.queue_flags.contains(vk::QueueFlags::COMPUTE))
            .ok_or("no compute queue")? as u32;
        let supported = unsafe { instance.enumerate_device_extension_properties(physical)? };
        let has = |name: &CStr| supported.iter().any(|e| unsafe { CStr::from_ptr(e.extension_name.as_ptr()) == name });
        let mut names = Vec::new();
        let mut f11 = vk::PhysicalDeviceVulkan11Features::default();
        let mut f12 = vk::PhysicalDeviceVulkan12Features::default();
        let mut f13 = vk::PhysicalDeviceVulkan13Features::default();
        let mut derivatives = vk::PhysicalDeviceComputeShaderDerivativesFeaturesNV::default();
        let mut coherent = vk::PhysicalDeviceCoherentMemoryFeaturesAMD::default();
        let mut cooperative = vk::PhysicalDeviceCooperativeMatrixFeaturesKHR::default();
        let mut mixed = fsr::features::MixedFeatures::default();
        let mut float8 = Float8::default();
        let mut matrix2 = CooperativeMatrix2::default();
        let fp8_extensions = has(c"VK_KHR_cooperative_matrix") && has(c"VK_EXT_shader_float8") && has(c"VK_NV_cooperative_matrix2");
        if props.device_id == 0x7550 && !fp8_extensions {
            return Err("RX 9070-series SDK replay requires all three FP8 matrix extensions".into());
        }
        let mut features = vk::PhysicalDeviceFeatures2::default()
            .push_next(&mut f11).push_next(&mut f12).push_next(&mut f13);
        if has(c"VK_KHR_compute_shader_derivatives") {
            names.push(c"VK_KHR_compute_shader_derivatives".as_ptr());
            features = features.push_next(&mut derivatives);
        }
        if has(c"VK_AMD_device_coherent_memory") {
            names.push(c"VK_AMD_device_coherent_memory".as_ptr());
            features = features.push_next(&mut coherent);
        }
        if has(c"VK_KHR_cooperative_matrix") {
            names.push(c"VK_KHR_cooperative_matrix".as_ptr());
            features = features.push_next(&mut cooperative);
        }
        if has(c"VK_VALVE_shader_mixed_float_dot_product") {
            names.push(c"VK_VALVE_shader_mixed_float_dot_product".as_ptr());
            features = features.push_next(&mut mixed);
        }
        if fp8_extensions {
            names.push(c"VK_EXT_shader_float8".as_ptr());
            names.push(c"VK_NV_cooperative_matrix2".as_ptr());
            features = features.push_next(&mut float8).push_next(&mut matrix2);
        }
        unsafe { instance.get_physical_device_features2(physical, &mut features) };
        let core = features.features;
        let fp8 = fp8_extensions && cooperative.cooperative_matrix != 0 && float8.shader_float8 != 0
            && float8.cooperative_matrix != 0 && matrix2.conversions != 0
            && f12.shader_float16 != 0 && f11.storage_buffer16_bit_access != 0
            && f11.variable_pointers != 0 && f12.vulkan_memory_model != 0
            && f13.subgroup_size_control != 0 && core.shader_int16 != 0
            && core.shader_storage_image_write_without_format != 0;
        if props.device_id == 0x7550 && !fp8 {
            return Err("RX 9070-series device lacks required FP8 shader/matrix feature bits".into());
        }
        eprintln!("SDK replay: FP8 feature admission={fp8} (not provider/model proof)");
        if f13.synchronization2 == 0 { return Err("synchronization2 is required".into()); }
        let mut features = vk::PhysicalDeviceFeatures2::default().features(core)
            .push_next(&mut f11).push_next(&mut f12).push_next(&mut f13);
        if has(c"VK_KHR_compute_shader_derivatives") { features = features.push_next(&mut derivatives); }
        if has(c"VK_AMD_device_coherent_memory") { features = features.push_next(&mut coherent); }
        if has(c"VK_KHR_cooperative_matrix") { features = features.push_next(&mut cooperative); }
        if has(c"VK_VALVE_shader_mixed_float_dot_product") { features = features.push_next(&mut mixed); }
        if fp8_extensions { features = features.push_next(&mut float8).push_next(&mut matrix2); }
        let queues = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(family).queue_priorities(&[1.0])];
        let info = vk::DeviceCreateInfo::default().queue_create_infos(&queues)
            .enabled_extension_names(&names).push_next(&mut features);
        let device = unsafe { instance.create_device(physical, &info, None)? };
        Ok((physical, device, family))
    }

    fn memory_type(&self, mask: u32, flags: vk::MemoryPropertyFlags) -> Result<u32> {
        (0..self.memory.memory_type_count)
            .find(|&i| mask & (1 << i) != 0 && self.memory.memory_types[i as usize].property_flags.contains(flags))
            .ok_or_else(|| "no compatible memory type".into())
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            let _ = self.device.device_wait_idle();
            self.device.destroy_device(None);
            self.instance.destroy_instance(None);
        }
    }
}

pub struct Image {
    gpu: Arc<Gpu>,
    pub raw: vk::Image,
    memory: vk::DeviceMemory,
    pub sdk: SdkImage,
    pub extent: [u32; 2],
    pub aspect: vk::ImageAspectFlags,
}

impl Image {
    pub fn new(gpu: &Arc<Gpu>, extent: [u32; 2], format: vk::Format, usage: vk::ImageUsageFlags, aspect: vk::ImageAspectFlags) -> Result<Self> {
        let info = vk::ImageCreateInfo::default().image_type(vk::ImageType::TYPE_2D)
            .format(format).extent(vk::Extent3D { width: extent[0], height: extent[1], depth: 1 })
            .mip_levels(1).array_layers(1).samples(vk::SampleCountFlags::TYPE_1)
            .tiling(vk::ImageTiling::OPTIMAL).usage(usage).sharing_mode(vk::SharingMode::EXCLUSIVE);
        let raw = unsafe { gpu.device.create_image(&info, None)? };
        let result = (|| -> Result<_> {
            let sdk = unsafe { SdkImage::new(raw, &info)? };
            let needs = unsafe { gpu.device.get_image_memory_requirements(raw) };
            let memory = unsafe { gpu.device.allocate_memory(&vk::MemoryAllocateInfo::default()
                .allocation_size(needs.size).memory_type_index(gpu.memory_type(needs.memory_type_bits, vk::MemoryPropertyFlags::DEVICE_LOCAL)?), None)? };
            if let Err(error) = unsafe { gpu.device.bind_image_memory(raw, memory, 0) } {
                unsafe { gpu.device.free_memory(memory, None) };
                return Err(error.into());
            }
            Ok(Self { gpu: gpu.clone(), raw, memory, sdk, extent, aspect })
        })();
        if result.is_err() { unsafe { gpu.device.destroy_image(raw, None) }; }
        result
    }

    pub fn region(&self, offset: u64) -> vk::BufferImageCopy {
        vk::BufferImageCopy::default().buffer_offset(offset)
            .image_subresource(vk::ImageSubresourceLayers::default().aspect_mask(self.aspect).layer_count(1))
            .image_extent(vk::Extent3D { width: self.extent[0], height: self.extent[1], depth: 1 })
    }

    pub fn transition(&self, command: vk::CommandBuffer, old: vk::ImageLayout, new: vk::ImageLayout,
                      src: vk::AccessFlags2, dst: vk::AccessFlags2,
                      src_stage: vk::PipelineStageFlags2, dst_stage: vk::PipelineStageFlags2) {
        let barrier = vk::ImageMemoryBarrier2::default().image(self.raw)
            .old_layout(old).new_layout(new).src_access_mask(src).dst_access_mask(dst)
            .src_stage_mask(src_stage).dst_stage_mask(dst_stage)
            .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED).dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
            .subresource_range(vk::ImageSubresourceRange::default().aspect_mask(self.aspect).level_count(1).layer_count(1));
        unsafe { self.gpu.device.cmd_pipeline_barrier2(command, &vk::DependencyInfo::default().image_memory_barriers(&[barrier])) };
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        unsafe {
            self.gpu.device.destroy_image(self.raw, None);
            self.gpu.device.free_memory(self.memory, None);
        }
    }
}

pub struct Buffer {
    gpu: Arc<Gpu>,
    pub raw: vk::Buffer,
    memory: vk::DeviceMemory,
    bytes: usize,
}

impl Buffer {
    pub fn new(gpu: &Arc<Gpu>, bytes: usize, usage: vk::BufferUsageFlags) -> Result<Self> {
        let raw = unsafe { gpu.device.create_buffer(&vk::BufferCreateInfo::default()
            .size(bytes as u64).usage(usage).sharing_mode(vk::SharingMode::EXCLUSIVE), None)? };
        let result = (|| -> Result<_> {
            let needs = unsafe { gpu.device.get_buffer_memory_requirements(raw) };
            let memory = unsafe { gpu.device.allocate_memory(&vk::MemoryAllocateInfo::default()
                .allocation_size(needs.size).memory_type_index(gpu.memory_type(needs.memory_type_bits,
                    vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT)?), None)? };
            if let Err(error) = unsafe { gpu.device.bind_buffer_memory(raw, memory, 0) } {
                unsafe { gpu.device.free_memory(memory, None) };
                return Err(error.into());
            }
            Ok(Self { gpu: gpu.clone(), raw, memory, bytes })
        })();
        if result.is_err() { unsafe { gpu.device.destroy_buffer(raw, None) }; }
        result
    }
    pub fn write(&self, planes: [&[u8]; 3]) -> Result<()> {
        if planes.iter().map(|p| p.len()).sum::<usize>() != self.bytes { return Err("upload size mismatch".into()); }
        unsafe {
            let ptr = self.gpu.device.map_memory(self.memory, 0, self.bytes as u64, vk::MemoryMapFlags::empty())? as *mut u8;
            let mut offset = 0;
            for plane in planes { std::ptr::copy_nonoverlapping(plane.as_ptr(), ptr.add(offset), plane.len()); offset += plane.len(); }
            self.gpu.device.unmap_memory(self.memory);
        }
        Ok(())
    }
    pub fn read(&self) -> Result<Vec<u8>> {
        unsafe {
            let ptr = self.gpu.device.map_memory(self.memory, 0, self.bytes as u64, vk::MemoryMapFlags::empty())? as *const u8;
            let output = std::slice::from_raw_parts(ptr, self.bytes).to_vec();
            self.gpu.device.unmap_memory(self.memory);
            Ok(output)
        }
    }
}
impl Drop for Buffer {
    fn drop(&mut self) {
        unsafe { self.gpu.device.destroy_buffer(self.raw, None); self.gpu.device.free_memory(self.memory, None); }
    }
}

pub struct Commands {
    gpu: Arc<Gpu>,
    pool: vk::CommandPool,
    pub raw: vk::CommandBuffer,
}
impl Commands {
    pub fn new(gpu: &Arc<Gpu>) -> Result<Self> {
        let pool = unsafe { gpu.device.create_command_pool(&vk::CommandPoolCreateInfo::default()
            .queue_family_index(gpu.family).flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER), None)? };
        let raw = match unsafe { gpu.device.allocate_command_buffers(&vk::CommandBufferAllocateInfo::default()
            .command_pool(pool).level(vk::CommandBufferLevel::PRIMARY).command_buffer_count(1)) } {
            Ok(buffers) => buffers[0],
            Err(error) => { unsafe { gpu.device.destroy_command_pool(pool, None) }; return Err(error.into()); }
        };
        Ok(Self { gpu: gpu.clone(), pool, raw })
    }
    pub fn begin(&self) -> Result<()> {
        unsafe {
            self.gpu.device.reset_command_buffer(self.raw, vk::CommandBufferResetFlags::empty())?;
            self.gpu.device.begin_command_buffer(self.raw, &vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT))?;
        }
        Ok(())
    }
    pub fn finish(&self) -> Result<()> {
        unsafe {
            self.gpu.device.end_command_buffer(self.raw)?;
            self.gpu.device.queue_submit(self.gpu.queue, &[vk::SubmitInfo::default().command_buffers(&[self.raw])], vk::Fence::null())?;
            self.gpu.device.queue_wait_idle(self.gpu.queue)?;
        }
        Ok(())
    }
}
impl Drop for Commands {
    fn drop(&mut self) {
        unsafe { let _ = self.gpu.device.device_wait_idle(); self.gpu.device.destroy_command_pool(self.pool, None); }
    }
}
