//! Open a discrete AMD device with the FSR 4.1.1 features enabled.
//!
//! Integrated GPUs are skipped from their properties alone. This does not create
//! a swapchain, submit, or present.

use std::ffi::CStr;
use std::mem::ManuallyDrop;

use ash::vk;

use crate::Request;
use crate::assets::{self, Loaded};
use crate::error::Error;
use crate::facts::{self, Facts};
use crate::reflect::Binding;

const AMD: u32 = 0x1002;
const MIXED_STYPE: i32 = 1_000_673_000;
const DERIV_STYPE: i32 = 1_000_201_000;

pub(crate) type PushFn = unsafe extern "system" fn(
    vk::CommandBuffer,
    vk::PipelineBindPoint,
    vk::PipelineLayout,
    u32,
    u32,
    *const vk::WriteDescriptorSet,
);

pub struct Upscaler {
    pub(crate) built: Option<Built>,
    pub(crate) gpu: Gpu,
}

pub(crate) struct Gpu {
    entry: ManuallyDrop<ash::Entry>,
    instance: ManuallyDrop<ash::Instance>,
    device: ManuallyDrop<ash::Device>,
    physical: vk::PhysicalDevice,
    family: u32,
    pub(crate) push: PushFn,
    pub(crate) name: String,
    ubo_align: u64,
}

pub(crate) struct Built {
    pub(crate) set: String,
    pub(crate) out_w: u32,
    pub(crate) out_h: u32,
    pub(crate) passes: Vec<PassGpu>,
    pub(crate) sampler: vk::Sampler,
    pub(crate) images: Vec<GpuImage>,
    pub(crate) buffers: Vec<GpuBuffer>,
    pub(crate) uploaded: bool,
    pub(crate) frame_index: u64,
    pub(crate) previous_render: (u32, u32),
    pub(crate) previous_pre_exposure: f32,
}

pub(crate) struct PassGpu {
    pub(crate) name: &'static str,
    pub(crate) pipeline: vk::Pipeline,
    pub(crate) layout: vk::PipelineLayout,
    pub(crate) set_layout: vk::DescriptorSetLayout,
    pub(crate) bindings: Vec<Binding>,
    pub(crate) local_x: u32,
}

pub(crate) struct GpuImage {
    pub(crate) role: &'static str,
    image: vk::Image,
    pub(crate) view: vk::ImageView,
    memory: vk::DeviceMemory,
}

impl GpuImage {
    pub(crate) fn raw(&self) -> vk::Image {
        self.image
    }
}

pub(crate) struct GpuBuffer {
    pub(crate) role: &'static str,
    pub(crate) buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    pub(crate) mapped: *mut u8,
}

impl Upscaler {
    /// Create the logical device. The next call that needs a presented frame is
    /// [`Self::build`] plus [`Self::record`], which the desktop runs on the Radeon.
    pub fn open() -> Result<Self, Error> {
        let gpu = Gpu::open()?;
        Ok(Self { built: None, gpu })
    }

    pub fn device_name(&self) -> &str {
        &self.gpu.name
    }

    /// Queue the desktop will submit on. This crate does not submit.
    pub fn queue_family(&self) -> u32 {
        self.gpu.family
    }

    pub fn build(&mut self, request: &Request) -> Result<(), Error> {
        if request.output_width == 0
            || request.output_height == 0
            || request.output_width > 3840
            || request.output_height > 2160
        {
            return Err(Error::Record("unsupported FSR output size".into()));
        }
        let set = assets::asset_set(
            request.output_width,
            request.output_height,
            request.ultra_performance,
        );
        let loaded = assets::load(&request.assets, &set)?;
        if let Some(previous) = self.built.take() {
            previous.destroy(self.gpu.device());
        }
        self.built = Some(self.gpu.resources(
            loaded,
            request.output_width,
            request.output_height,
        )?);
        Ok(())
    }
}

impl Drop for Upscaler {
    fn drop(&mut self) {
        if let Some(built) = self.built.take() {
            built.destroy(self.gpu.device());
        }
    }
}

impl Gpu {
    fn open() -> Result<Self, Error> {
        let entry = unsafe { ash::Entry::load() }
            .map_err(|_| Error::Vulkan("vkGetInstanceProcAddr", -1))?;
        let app = vk::ApplicationInfo::default().api_version(vk::API_VERSION_1_3);
        let info = vk::InstanceCreateInfo::default().application_info(&app);
        let instance = unsafe { entry.create_instance(&info, None) }
            .map_err(|err| Error::Vulkan("vkCreateInstance", err.as_raw()))?;
        let chosen = match choose(&instance) {
            Ok(chosen) => chosen,
            Err(err) => {
                unsafe { instance.destroy_instance(None) };
                return Err(err);
            }
        };
        let device = match create_device(&instance, chosen.physical, chosen.family, &chosen.facts) {
            Ok(device) => device,
            Err(err) => {
                unsafe { instance.destroy_instance(None) };
                return Err(err);
            }
        };
        let push = push_fn(&instance, device.handle())
            .ok_or(Error::Requirement("VK_KHR_push_descriptor"))?;
        let props = unsafe { instance.get_physical_device_properties(chosen.physical) };
        let align = props.limits.min_uniform_buffer_offset_alignment.max(256);
        Ok(Self {
            entry: ManuallyDrop::new(entry),
            instance: ManuallyDrop::new(instance),
            device: ManuallyDrop::new(device),
            physical: chosen.physical,
            family: chosen.family,
            push,
            name: chosen.name,
            ubo_align: align,
        })
    }

    pub(crate) fn device(&self) -> &ash::Device {
        &self.device
    }

    pub(crate) fn align(&self) -> u64 {
        self.ubo_align
    }

    fn resources(&self, loaded: Loaded, width: u32, height: u32) -> Result<Built, Error> {
        let sampler = linear_sampler(self.device())?;
        let mut passes = Vec::new();
        for pass in &loaded.passes {
            match pass_pipeline(
                self.device(),
                pass.name,
                &pass.words,
                &pass.reflection,
                sampler,
            ) {
                Ok(pipeline) => passes.push(pipeline),
                Err(err) => {
                    destroy_passes(self.device(), &passes);
                    unsafe { self.device().destroy_sampler(sampler, None) };
                    return Err(err);
                }
            }
        }
        let tier2160 = width > 1920 || height > 1080;
        let images = match internal_images(self, width, height) {
            Ok(images) => images,
            Err(err) => {
                destroy_passes(self.device(), &passes);
                unsafe { self.device().destroy_sampler(sampler, None) };
                return Err(err);
            }
        };
        let buffers = match internal_buffers(self, &loaded.initializer, tier2160) {
            Ok(buffers) => buffers,
            Err(err) => {
                destroy_images(self.device(), &images);
                destroy_passes(self.device(), &passes);
                unsafe { self.device().destroy_sampler(sampler, None) };
                return Err(err);
            }
        };
        if let Some(tensor) = buffers.iter().find(|buffer| buffer.role == "tensor") {
            write_tensor(tensor, width, height);
        }
        Ok(Built {
            set: loaded.set,
            out_w: width,
            out_h: height,
            passes,
            sampler,
            images,
            buffers,
            uploaded: false,
            frame_index: 0,
            previous_render: (0, 0),
            previous_pre_exposure: 0.0,
        })
    }
}

impl Drop for Gpu {
    fn drop(&mut self) {
        unsafe {
            ManuallyDrop::drop(&mut self.device);
            ManuallyDrop::drop(&mut self.instance);
            ManuallyDrop::drop(&mut self.entry);
        }
    }
}

struct Chosen {
    physical: vk::PhysicalDevice,
    family: u32,
    name: String,
    facts: Facts,
}

fn choose(instance: &ash::Instance) -> Result<Chosen, Error> {
    let devices = unsafe { instance.enumerate_physical_devices() }
        .map_err(|err| Error::Vulkan("vkEnumeratePhysicalDevices", err.as_raw()))?;
    let mut seen = Vec::new();
    for physical in devices {
        let props = unsafe { instance.get_physical_device_properties(physical) };
        let name = device_name(&props);
        let kind = format!("{name} ({:?})", props.device_type);
        if props.vendor_id != AMD || props.device_type != vk::PhysicalDeviceType::DISCRETE_GPU {
            seen.push(kind);
            continue;
        }
        let family = queue_family(instance, physical)
            .ok_or(Error::Requirement("graphics and compute queue"))?;
        let facts = query_facts(instance, physical)?;
        if let Some(missing) = facts::missing(&facts) {
            return Err(Error::Requirement(missing));
        }
        return Ok(Chosen {
            physical,
            family,
            name,
            facts,
        });
    }
    if seen.is_empty() {
        seen.push("no Vulkan device".into());
    }
    Err(Error::NoRadeon { seen })
}

fn queue_family(instance: &ash::Instance, physical: vk::PhysicalDevice) -> Option<u32> {
    let families = unsafe { instance.get_physical_device_queue_family_properties(physical) };
    families.iter().enumerate().find_map(|(index, family)| {
        let flags = family.queue_flags;
        (flags.contains(vk::QueueFlags::GRAPHICS) && flags.contains(vk::QueueFlags::COMPUTE))
            .then_some(index as u32)
    })
}

fn query_facts(instance: &ash::Instance, physical: vk::PhysicalDevice) -> Result<Facts, Error> {
    let extensions = unsafe { instance.enumerate_device_extension_properties(physical) }
        .map_err(|err| Error::Vulkan("vkEnumerateDeviceExtensionProperties", err.as_raw()))?;
    let names: Vec<String> = extensions.iter().map(extension_name).collect();
    let mut mixed = MixedFeatures {
        s_type: vk::StructureType::from_raw(MIXED_STYPE),
        p_next: std::ptr::null_mut(),
        float16_acc_f32: 0,
        float16_acc_f16: 0,
        bf16: 0,
        f8: 0,
    };
    let mut deriv = DerivFeatures {
        s_type: vk::StructureType::from_raw(DERIV_STYPE),
        p_next: &mut mixed as *mut MixedFeatures as *mut std::ffi::c_void,
        quads: 0,
        linear: 0,
    };
    let mut f13 = vk::PhysicalDeviceVulkan13Features::default();
    f13.p_next = &mut deriv as *mut DerivFeatures as *mut std::ffi::c_void;
    let mut f12 = vk::PhysicalDeviceVulkan12Features::default();
    f12.p_next = &mut f13 as *mut vk::PhysicalDeviceVulkan13Features as *mut std::ffi::c_void;
    let mut features = vk::PhysicalDeviceFeatures2::default();
    features.p_next = &mut f12 as *mut vk::PhysicalDeviceVulkan12Features as *mut std::ffi::c_void;
    unsafe { instance.get_physical_device_features2(physical, &mut features) };
    let mut floats = vk::PhysicalDeviceFloatControlsProperties::default();
    let mut subgroup = vk::PhysicalDeviceSubgroupProperties::default();
    subgroup.p_next =
        &mut floats as *mut vk::PhysicalDeviceFloatControlsProperties as *mut std::ffi::c_void;
    let mut properties = vk::PhysicalDeviceProperties2::default();
    properties.p_next =
        &mut subgroup as *mut vk::PhysicalDeviceSubgroupProperties as *mut std::ffi::c_void;
    unsafe { instance.get_physical_device_properties2(physical, &mut properties) };
    Ok(Facts {
        shader_float16: f12.shader_float16 != 0,
        shader_int8: f12.shader_int8 != 0,
        shader_int16: features.features.shader_int16 != 0,
        shader_integer_dot_product: f13.shader_integer_dot_product != 0,
        mixed_float16_acc_f32: mixed.float16_acc_f32 != 0,
        compute_derivative_group_linear: deriv.linear != 0,
        subgroup_compute: subgroup
            .supported_stages
            .contains(vk::ShaderStageFlags::COMPUTE),
        subgroup_quad: subgroup
            .supported_operations
            .contains(vk::SubgroupFeatureFlags::QUAD),
        denorm_preserve_f16: floats.shader_denorm_preserve_float16 != 0,
        storage_write_without_format: features.features.shader_storage_image_write_without_format
            != 0,
        synchronization2: f13.synchronization2 != 0,
        push_descriptor: names.iter().any(|name| name == "VK_KHR_push_descriptor"),
        mixed_extension: names
            .iter()
            .any(|name| name == "VK_VALVE_shader_mixed_float_dot_product"),
        derivatives_extension: names
            .iter()
            .any(|name| name == "VK_KHR_compute_shader_derivatives"),
    })
}

fn create_device(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
    family: u32,
    facts: &Facts,
) -> Result<ash::Device, Error> {
    let _ = facts;
    let mut mixed = MixedFeatures {
        s_type: vk::StructureType::from_raw(MIXED_STYPE),
        p_next: std::ptr::null_mut(),
        float16_acc_f32: 1,
        float16_acc_f16: 0,
        bf16: 0,
        f8: 0,
    };
    let mut deriv = DerivFeatures {
        s_type: vk::StructureType::from_raw(DERIV_STYPE),
        p_next: &mut mixed as *mut MixedFeatures as *mut std::ffi::c_void,
        quads: 0,
        linear: 1,
    };
    let mut f13 = vk::PhysicalDeviceVulkan13Features::default();
    f13.p_next = &mut deriv as *mut DerivFeatures as *mut std::ffi::c_void;
    f13.synchronization2 = 1;
    f13.shader_integer_dot_product = 1;
    let mut f12 = vk::PhysicalDeviceVulkan12Features::default();
    f12.p_next = &mut f13 as *mut vk::PhysicalDeviceVulkan13Features as *mut std::ffi::c_void;
    f12.shader_float16 = 1;
    f12.shader_int8 = 1;
    let mut core = vk::PhysicalDeviceFeatures::default();
    core.shader_int16 = 1;
    core.shader_storage_image_write_without_format = 1;
    let mut features = vk::PhysicalDeviceFeatures2::default();
    features.p_next = &mut f12 as *mut vk::PhysicalDeviceVulkan12Features as *mut std::ffi::c_void;
    features.features = core;
    let names = [
        c"VK_KHR_push_descriptor".as_ptr(),
        c"VK_KHR_compute_shader_derivatives".as_ptr(),
        c"VK_VALVE_shader_mixed_float_dot_product".as_ptr(),
    ];
    let priority = 1.0f32;
    let queue = vk::DeviceQueueCreateInfo::default()
        .queue_family_index(family)
        .queue_priorities(std::slice::from_ref(&priority));
    let info = vk::DeviceCreateInfo::default()
        .push_next(&mut features)
        .queue_create_infos(std::slice::from_ref(&queue))
        .enabled_extension_names(&names);
    unsafe { instance.create_device(physical, &info, None) }
        .map_err(|err| Error::Vulkan("vkCreateDevice", err.as_raw()))
}

fn push_fn(instance: &ash::Instance, device: vk::Device) -> Option<PushFn> {
    let pointer =
        unsafe { instance.get_device_proc_addr(device, c"vkCmdPushDescriptorSetKHR".as_ptr()) }?;
    // The loaded proc is vkCmdPushDescriptorSetKHR. PushFn matches that call.
    Some(unsafe { std::mem::transmute::<_, PushFn>(pointer) })
}

#[repr(C)]
struct MixedFeatures {
    s_type: vk::StructureType,
    p_next: *mut std::ffi::c_void,
    float16_acc_f32: u32,
    float16_acc_f16: u32,
    bf16: u32,
    f8: u32,
}

#[repr(C)]
struct DerivFeatures {
    s_type: vk::StructureType,
    p_next: *mut std::ffi::c_void,
    quads: u32,
    linear: u32,
}

fn device_name(props: &vk::PhysicalDeviceProperties) -> String {
    let bytes = &props.device_name;
    let end = bytes
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(bytes.len());
    String::from_utf8_lossy(unsafe { std::slice::from_raw_parts(bytes.as_ptr().cast(), end) })
        .into_owned()
}

fn extension_name(ext: &vk::ExtensionProperties) -> String {
    unsafe { CStr::from_ptr(ext.extension_name.as_ptr()) }
        .to_string_lossy()
        .into_owned()
}

fn linear_sampler(device: &ash::Device) -> Result<vk::Sampler, Error> {
    let info = vk::SamplerCreateInfo::default()
        .mag_filter(vk::Filter::LINEAR)
        .min_filter(vk::Filter::LINEAR)
        .mipmap_mode(vk::SamplerMipmapMode::LINEAR)
        .address_mode_u(vk::SamplerAddressMode::CLAMP_TO_EDGE)
        .address_mode_v(vk::SamplerAddressMode::CLAMP_TO_EDGE)
        .address_mode_w(vk::SamplerAddressMode::CLAMP_TO_EDGE)
        .max_lod(vk::LOD_CLAMP_NONE);
    unsafe { device.create_sampler(&info, None) }
        .map_err(|err| Error::Vulkan("vkCreateSampler", err.as_raw()))
}

fn pass_pipeline(
    device: &ash::Device,
    name: &'static str,
    words: &[u32],
    reflection: &crate::reflect::Reflection,
    sampler: vk::Sampler,
) -> Result<PassGpu, Error> {
    let mut layouts = Vec::new();
    for binding in &reflection.bindings {
        let mut layout = vk::DescriptorSetLayoutBinding::default()
            .binding(binding.binding)
            .descriptor_type(binding.kind)
            .descriptor_count(1)
            .stage_flags(vk::ShaderStageFlags::COMPUTE);
        if binding.kind == vk::DescriptorType::SAMPLER {
            layout = layout.immutable_samplers(std::slice::from_ref(&sampler));
        }
        layouts.push(layout);
    }
    let set_info = vk::DescriptorSetLayoutCreateInfo::default()
        .flags(vk::DescriptorSetLayoutCreateFlags::PUSH_DESCRIPTOR_KHR)
        .bindings(&layouts);
    let set_layout = unsafe { device.create_descriptor_set_layout(&set_info, None) }
        .map_err(|err| Error::Vulkan("vkCreateDescriptorSetLayout", err.as_raw()))?;
    let pipe_info =
        vk::PipelineLayoutCreateInfo::default().set_layouts(std::slice::from_ref(&set_layout));
    let layout = match unsafe { device.create_pipeline_layout(&pipe_info, None) } {
        Ok(layout) => layout,
        Err(err) => {
            unsafe { device.destroy_descriptor_set_layout(set_layout, None) };
            return Err(Error::Vulkan("vkCreatePipelineLayout", err.as_raw()));
        }
    };
    let module_info = vk::ShaderModuleCreateInfo::default().code(words);
    let module = match unsafe { device.create_shader_module(&module_info, None) } {
        Ok(module) => module,
        Err(err) => {
            unsafe {
                device.destroy_pipeline_layout(layout, None);
                device.destroy_descriptor_set_layout(set_layout, None);
            }
            return Err(Error::Vulkan("vkCreateShaderModule", err.as_raw()));
        }
    };
    let entry = std::ffi::CString::new(reflection.entry.as_str())
        .map_err(|_| Error::Assets(format!("{name}: entry point")))?;
    let stage = vk::PipelineShaderStageCreateInfo::default()
        .stage(vk::ShaderStageFlags::COMPUTE)
        .module(module)
        .name(entry.as_c_str());
    let pipe = vk::ComputePipelineCreateInfo::default()
        .stage(stage)
        .layout(layout);
    let result =
        unsafe { device.create_compute_pipelines(vk::PipelineCache::null(), &[pipe], None) };
    unsafe { device.destroy_shader_module(module, None) };
    let pipeline = match result {
        Ok(pipelines) => pipelines.into_iter().next().unwrap_or(vk::Pipeline::null()),
        Err((_, err)) => {
            unsafe {
                device.destroy_pipeline_layout(layout, None);
                device.destroy_descriptor_set_layout(set_layout, None);
            }
            return Err(Error::Vulkan("vkCreateComputePipelines", err.as_raw()));
        }
    };
    if pipeline == vk::Pipeline::null() {
        return Err(Error::Vulkan("vkCreateComputePipelines", -1));
    }
    Ok(PassGpu {
        name,
        pipeline,
        layout,
        set_layout,
        bindings: reflection.bindings.clone(),
        local_x: reflection.local_size[0],
    })
}

fn internal_images(gpu: &Gpu, width: u32, height: u32) -> Result<Vec<GpuImage>, Error> {
    let mip = crate::passes::ceil_div(width, 16).max(1);
    let mip_h = crate::passes::ceil_div(height, 16).max(1);
    let specs = [
        ("recurrent", vk::Format::R8G8B8A8_UNORM, width, height),
        ("history", vk::Format::R16G16B16A16_SFLOAT, width, height),
        (
            "reprojected",
            vk::Format::R16G16B16A16_SFLOAT,
            width,
            height,
        ),
        ("mlsr", vk::Format::R16G16B16A16_SFLOAT, width, height),
        ("exposure", vk::Format::R32_SFLOAT, 2, 1),
        ("exposure_identity", vk::Format::R32_SFLOAT, 2, 1),
        ("spd_atomic", vk::Format::R32_UINT, 1, 1),
        ("spd_mip5", vk::Format::R32_SFLOAT, mip, mip_h),
    ];
    let mut images = Vec::new();
    for (role, format, w, h) in specs {
        match make_image(gpu, role, format, w, h) {
            Ok(image) => images.push(image),
            Err(err) => {
                destroy_images(gpu.device(), &images);
                return Err(err);
            }
        }
    }
    Ok(images)
}

fn internal_buffers(
    gpu: &Gpu,
    initializer: &[u8],
    tier2160: bool,
) -> Result<Vec<GpuBuffer>, Error> {
    let scratch = if tier2160 { 83_232_256 } else { 20_880_256 };
    let specs = [
        (
            "scratch",
            scratch,
            false,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_DST,
        ),
        (
            "initializer",
            131_072,
            false,
            vk::BufferUsageFlags::STORAGE_BUFFER | vk::BufferUsageFlags::TRANSFER_DST,
        ),
        ("staging", 131_072, true, vk::BufferUsageFlags::TRANSFER_SRC),
        (
            "ubo",
            gpu.align() * 4 * 8,
            true,
            vk::BufferUsageFlags::UNIFORM_BUFFER,
        ),
        ("tensor", 512, true, vk::BufferUsageFlags::UNIFORM_BUFFER),
    ];
    let mut buffers = Vec::new();
    for (role, size, host, usage) in specs {
        match make_buffer(gpu, role, size, host, usage) {
            Ok(buffer) => buffers.push(buffer),
            Err(err) => {
                destroy_buffers(gpu.device(), &buffers);
                return Err(err);
            }
        }
    }
    if let Some(staging) = buffers.iter().find(|buffer| buffer.role == "staging") {
        if !staging.mapped.is_null() {
            unsafe {
                std::ptr::copy_nonoverlapping(
                    initializer.as_ptr(),
                    staging.mapped,
                    initializer.len(),
                )
            };
        }
    }
    Ok(buffers)
}

fn write_tensor(buffer: &GpuBuffer, width: u32, height: u32) {
    if buffer.mapped.is_null() {
        return;
    }
    let aw = (width + 7) & !7;
    let ah = (height + 7) & !7;
    const SHIFT: [u32; 17] = [1, 0, 1, 1, 2, 2, 2, 3, 3, 3, 2, 2, 1, 1, 0, 0, 0];
    unsafe { std::ptr::write_bytes(buffer.mapped, 0, 512) };
    for (index, shift) in SHIFT.iter().enumerate() {
        let base = buffer.mapped.cast::<u32>();
        unsafe {
            *base.add(index * 4) = aw >> shift;
            *base.add(index * 4 + 1) = ah >> shift;
        }
    }
}

fn make_image(
    gpu: &Gpu,
    role: &'static str,
    format: vk::Format,
    width: u32,
    height: u32,
) -> Result<GpuImage, Error> {
    let info = vk::ImageCreateInfo::default()
        .image_type(vk::ImageType::TYPE_2D)
        .format(format)
        .extent(vk::Extent3D {
            width,
            height,
            depth: 1,
        })
        .mip_levels(1)
        .array_layers(1)
        .samples(vk::SampleCountFlags::TYPE_1)
        .tiling(vk::ImageTiling::OPTIMAL)
        .usage(
            vk::ImageUsageFlags::STORAGE
                | vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_DST
                | vk::ImageUsageFlags::TRANSFER_SRC,
        );
    let image = unsafe { gpu.device().create_image(&info, None) }
        .map_err(|err| Error::Vulkan("vkCreateImage", err.as_raw()))?;
    let memory = match bind_image(gpu, image) {
        Ok(memory) => memory,
        Err(err) => {
            unsafe { gpu.device().destroy_image(image, None) };
            return Err(err);
        }
    };
    let view_info = vk::ImageViewCreateInfo::default()
        .image(image)
        .view_type(vk::ImageViewType::TYPE_2D)
        .format(format)
        .subresource_range(vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: 1,
        });
    let view = match unsafe { gpu.device().create_image_view(&view_info, None) } {
        Ok(view) => view,
        Err(err) => {
            unsafe {
                gpu.device().free_memory(memory, None);
                gpu.device().destroy_image(image, None);
            }
            return Err(Error::Vulkan("vkCreateImageView", err.as_raw()));
        }
    };
    Ok(GpuImage {
        role,
        image,
        view,
        memory,
    })
}

fn make_buffer(
    gpu: &Gpu,
    role: &'static str,
    size: u64,
    host: bool,
    usage: vk::BufferUsageFlags,
) -> Result<GpuBuffer, Error> {
    let info = vk::BufferCreateInfo::default().size(size).usage(usage);
    let buffer = unsafe { gpu.device().create_buffer(&info, None) }
        .map_err(|err| Error::Vulkan("vkCreateBuffer", err.as_raw()))?;
    let (memory, mapped) = match bind_buffer(gpu, buffer, host) {
        Ok(bound) => bound,
        Err(err) => {
            unsafe { gpu.device().destroy_buffer(buffer, None) };
            return Err(err);
        }
    };
    Ok(GpuBuffer {
        role,
        buffer,
        memory,
        mapped,
    })
}

fn bind_image(gpu: &Gpu, image: vk::Image) -> Result<vk::DeviceMemory, Error> {
    let req = unsafe { gpu.device().get_image_memory_requirements(image) };
    let memory = allocate(gpu, req, vk::MemoryPropertyFlags::DEVICE_LOCAL)?;
    unsafe { gpu.device().bind_image_memory(image, memory, 0) }.map_err(|err| {
        unsafe { gpu.device().free_memory(memory, None) };
        Error::Vulkan("vkBindImageMemory", err.as_raw())
    })?;
    Ok(memory)
}

fn bind_buffer(
    gpu: &Gpu,
    buffer: vk::Buffer,
    host: bool,
) -> Result<(vk::DeviceMemory, *mut u8), Error> {
    let req = unsafe { gpu.device().get_buffer_memory_requirements(buffer) };
    let flags = if host {
        vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT
    } else {
        vk::MemoryPropertyFlags::DEVICE_LOCAL
    };
    let memory = allocate(gpu, req, flags)?;
    if let Err(err) = unsafe { gpu.device().bind_buffer_memory(buffer, memory, 0) } {
        unsafe { gpu.device().free_memory(memory, None) };
        return Err(Error::Vulkan("vkBindBufferMemory", err.as_raw()));
    }
    if !host {
        return Ok((memory, std::ptr::null_mut()));
    }
    let mapped = unsafe {
        gpu.device()
            .map_memory(memory, 0, vk::WHOLE_SIZE, vk::MemoryMapFlags::empty())
    }
    .map_err(|err| {
        unsafe { gpu.device().free_memory(memory, None) };
        Error::Vulkan("vkMapMemory", err.as_raw())
    })?;
    Ok((memory, mapped.cast()))
}

fn allocate(
    gpu: &Gpu,
    req: vk::MemoryRequirements,
    flags: vk::MemoryPropertyFlags,
) -> Result<vk::DeviceMemory, Error> {
    let props = unsafe {
        gpu.instance
            .get_physical_device_memory_properties(gpu.physical)
    };
    let mut index = None;
    for candidate in 0..props.memory_type_count {
        let kind = props.memory_types[candidate as usize];
        if req.memory_type_bits & (1 << candidate) != 0 && kind.property_flags.contains(flags) {
            index = Some(candidate);
            break;
        }
    }
    let Some(memory_type_index) = index else {
        return Err(Error::Vulkan("vkAllocateMemory", -1));
    };
    let info = vk::MemoryAllocateInfo::default()
        .allocation_size(req.size)
        .memory_type_index(memory_type_index);
    unsafe { gpu.device().allocate_memory(&info, None) }
        .map_err(|err| Error::Vulkan("vkAllocateMemory", err.as_raw()))
}

impl Built {
    pub(crate) fn destroy(self, device: &ash::Device) {
        destroy_buffers(device, &self.buffers);
        destroy_images(device, &self.images);
        destroy_passes(device, &self.passes);
        unsafe { device.destroy_sampler(self.sampler, None) };
    }

    pub(crate) fn image(&self, role: &str) -> Option<&GpuImage> {
        self.images.iter().find(|image| image.role == role)
    }

    pub(crate) fn buffer(&self, role: &str) -> Option<&GpuBuffer> {
        self.buffers.iter().find(|buffer| buffer.role == role)
    }
}

fn destroy_passes(device: &ash::Device, passes: &[PassGpu]) {
    for pass in passes {
        unsafe {
            device.destroy_pipeline(pass.pipeline, None);
            device.destroy_pipeline_layout(pass.layout, None);
            device.destroy_descriptor_set_layout(pass.set_layout, None);
        }
    }
}

fn destroy_images(device: &ash::Device, images: &[GpuImage]) {
    for image in images {
        unsafe {
            device.destroy_image_view(image.view, None);
            device.destroy_image(image.image, None);
            device.free_memory(image.memory, None);
        }
    }
}

fn destroy_buffers(device: &ash::Device, buffers: &[GpuBuffer]) {
    for buffer in buffers {
        unsafe {
            if !buffer.mapped.is_null() {
                device.unmap_memory(buffer.memory);
            }
            device.destroy_buffer(buffer.buffer, None);
            device.free_memory(buffer.memory, None);
        }
    }
}
