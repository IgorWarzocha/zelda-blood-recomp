//! Device-owned Vulkan objects and destruction ordering.
use crate::Error;
use ash::vk;
pub(in crate::gpu) struct Logical {
    /// Complete prerequisites actually enabled on this device, not support alone.
    pub(in crate::gpu) fsr: Option<fsr::Facts>,
    pub(in crate::gpu) limits: vk::PhysicalDeviceLimits,
    pub(in crate::gpu) formats: super::formats::Formats,
    pub(in crate::gpu) mesh_limits: Option<super::properties::MeshLimits>,
    pub(in crate::gpu) max_readback_size: u64,
    pub(in crate::gpu) max_compute_subgroups: u32,
    pub(in crate::gpu) core_features: vk::PhysicalDeviceFeatures,
    pub(in crate::gpu) shader_float16: bool,
    pub(in crate::gpu) preserved_float16: bool,
    pub(in crate::gpu) denorm_flush_32: bool,
    pub(in crate::gpu) shader_int8: bool,
    pub(in crate::gpu) storage_buffer8: bool,
    pub(in crate::gpu) storage_buffer16: bool,
    pub(in crate::gpu) shader_stencil_export: bool,
    pub(in crate::gpu) maintenance5: bool,
    pub(in crate::gpu) dynamic_texture_offsets: bool,
    pub(in crate::gpu) pipeline_cache_control: bool,
    pub(in crate::gpu) host_query_reset: bool,
    pub(in crate::gpu) texel_alignment: [u64; 2],
    pub(in crate::gpu) texel_single_alignment: [bool; 2],
    pub(in crate::gpu) buffer_int64_atomics: bool,
    pub(in crate::gpu) shared_int64_atomics: bool,
    pub(in crate::gpu) device: ash::Device,
    pub(in crate::gpu) device_fault: Option<super::super::device_fault::Monitor>,
    pub(in crate::gpu) queue: vk::Queue,
    pub(in crate::gpu) host_queue: vk::Queue,
    pub(in crate::gpu) queue_access: std::sync::Mutex<()>,
    pub(in crate::gpu) family: u32,
    pub(in crate::gpu) pool: vk::CommandPool,
    pub(in crate::gpu) swapchain: ash::khr::swapchain::Device,
    pub(in crate::gpu) view_2d: bool,
    pub(in crate::gpu) provoking_last: bool,
    pub(in crate::gpu) mesh: Option<ash::ext::mesh_shader::Device>,
    pub(in crate::gpu) task: bool,
    pub(in crate::gpu) primitive_rate_mesh: bool,
    pub(in crate::gpu) draw_indirect_count: bool,
    pub(in crate::gpu) draw_indirect_first_instance: bool,
    pub(in crate::gpu) index_type_uint8: bool,
    pub(in crate::gpu) depth_clip_control: bool,
    pub(in crate::gpu) calibrated_timestamps: bool,
    pub(in crate::gpu) memory_budget: bool,
    pub(in crate::gpu) host_import: Option<ash::ext::external_memory_host::Device>,
    pub(in crate::gpu) host_import_alignment: Option<u64>,
    pub(in crate::gpu) cooperative_matrix: bool,
    pub(in crate::gpu) buffer_device_address: bool,
    pub(in crate::gpu) native_subgroup_size: u32,
    pub(in crate::gpu) native_subgroup_stages: vk::ShaderStageFlags,
    pub(in crate::gpu) native_subgroup_operations: vk::SubgroupFeatureFlags,
    pub(in crate::gpu) native_subgroup32_stages: vk::ShaderStageFlags,
    pub(in crate::gpu) native_shader_stages: vk::ShaderStageFlags,
    pub(in crate::gpu) null_descriptor: bool,
    pub(in crate::gpu) native_bindless: bool,
    pub(in crate::gpu) native_graphics: Option<super::super::native_graphics::Native>,
    pub(in crate::gpu) generated_commands: Option<super::super::generated_commands::Device>,
    pub(in crate::gpu) shader_draw_parameters: bool,
    pub(in crate::gpu) sampler_anisotropy: bool,
    pub(in crate::gpu) sampler_mirror_clamp_to_edge: bool,
    pub(in crate::gpu) sampler_anisotropy_floor: f32,
    pub(in crate::gpu) shader_libraries: super::super::game::graphics::libraries::Cache,
    pub(in crate::gpu) shading_rate: Option<super::super::shading_rate::Capabilities>,
    pub(in crate::gpu) attachment_feedback: bool,
    pub(in crate::gpu) pipeline_cache: super::super::pipeline_cache::PipelineCache,
    pub(in crate::gpu) pipeline_capture: Option<super::super::pipeline_capture::Capture>,
}

impl Logical {
    pub(in crate::gpu) fn destroy(&self) {
        if let Some(generated) = &self.generated_commands {
            generated.destroy(&self.device);
        }
        self.shader_libraries.destroy(&self.device);
        self.pipeline_cache.destroy(&self.device);
        unsafe {
            self.device.destroy_command_pool(self.pool, None);
            self.device.destroy_device(None);
        }
    }
}

pub(super) fn monitors(
    loaded: &super::Loaded,
    adapter: &super::Adapter,
    device: &ash::Device,
    generated: Option<&super::generated_commands::Configuration>,
    drm: bool,
    faults: Option<(bool, bool)>,
) -> Result<
    (
        Option<super::super::device_fault::Monitor>,
        Option<super::generated_commands::Device>,
    ),
    Error,
> {
    let result = (|| {
        let generated = generated
            .map(|config| super::generated_commands::Device::load(loaded, device, config))
            .transpose()?;
        let monitor = super::super::device_fault::Monitor::load(
            loaded.instance(),
            device,
            adapter.physical,
            drm,
            faults,
        )?;
        Ok((monitor, generated))
    })();
    if result.is_err() {
        unsafe { device.destroy_device(None) };
    }
    result
}

pub(super) fn command_pool(device: &ash::Device, family: u32) -> Result<vk::CommandPool, Error> {
    let info = vk::CommandPoolCreateInfo::default()
        .queue_family_index(family)
        .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
    unsafe { device.create_command_pool(&info, None) }.map_err(open_err)
}

fn open_err(result: vk::Result) -> Error {
    super::open_err(result)
}
