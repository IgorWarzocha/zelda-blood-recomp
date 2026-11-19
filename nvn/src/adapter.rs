use crate::{Error, presentation::WindowSurface};
use ash::{ext, khr, vk};
use std::ffi::CStr;

/// Device facts used when choosing an executable shader variant. These are the
/// enabled features, not a promise based on a vendor or a Vulkan version.
pub struct GpuCaps {
    pub core: vk::PhysicalDeviceFeatures,
    pub limits: vk::PhysicalDeviceLimits,
    pub subgroup_size: u32,
    pub subgroup32_stages: vk::ShaderStageFlags,
    pub subgroup_stages: vk::ShaderStageFlags,
    pub subgroup_operations: vk::SubgroupFeatureFlags,
    pub float16: bool,
    pub int8: bool,
    pub storage8: bool,
    pub storage16: bool,
    pub runtime_arrays: bool,
    pub sampled_nonuniform: bool,
    pub storage_nonuniform: bool,
    pub int64_buffer_atomics: bool,
    pub int64_shared_atomics: bool,
    pub preserved_float16: bool,
    pub denorm_flush_32: bool,
    pub mirror_clamp: bool,
    pub dynamic_texture_offsets: bool,
    pub pipeline_cache_control: bool,
    pub cooperative_matrix: bool,
    pub depth_clip_control: bool,
    pub provoking_last: bool,
    pub mesh_shader: bool,
    pub task_shader: bool,
    pub mesh_groups: [u32; 3],
    pub mesh_group_total: u32,
    pub task_groups: [u32; 3],
    pub task_group_total: u32,
    pub index8: bool,
    /// Nonzero only when DEVICE calibration is enabled on the graphics device.
    pub timestamp_bits: u32,
    pub fsr: Option<native_vk::scene::FsrFacts>,
}
pub(crate) struct Adapter {
    pub physical: vk::PhysicalDevice,
    pub device: ash::Device,
    pub family: u32,
    pub present: Option<(u32, u32)>,
    pub caps: GpuCaps,
    pub heaps: vk::PhysicalDeviceMemoryProperties,
    pub name: String,
}
impl Adapter {
    pub fn open(
        entry: &ash::Entry,
        instance: &ash::Instance,
        window: Option<&WindowSurface>,
    ) -> Result<Self, Error> {
        let required = [
            khr::swapchain::NAME,
            khr::present_id::NAME,
            khr::present_wait::NAME,
            ext::swapchain_maintenance1::NAME,
        ];
        for physical in unsafe { instance.enumerate_physical_devices() }? {
            let mut p11 = vk::PhysicalDeviceVulkan11Properties::default();
            let mut p12 = vk::PhysicalDeviceVulkan12Properties::default();
            let mut p13 = vk::PhysicalDeviceVulkan13Properties::default();
            let mut props = vk::PhysicalDeviceProperties2::default()
                .push_next(&mut p11)
                .push_next(&mut p12)
                .push_next(&mut p13);
            unsafe { instance.get_physical_device_properties2(physical, &mut props) };
            let p = props.properties;
            if p.device_type != vk::PhysicalDeviceType::DISCRETE_GPU
                || p.vendor_id != 0x1002
                || p.api_version < vk::API_VERSION_1_3
            {
                continue;
            }
            let exts = unsafe { instance.enumerate_device_extension_properties(physical) }?;
            let available = |name: &CStr| {
                exts.iter()
                    .any(|e| unsafe { CStr::from_ptr(e.extension_name.as_ptr()) } == name)
            };
            if window.is_some() && required.iter().any(|n| !available(n)) {
                continue;
            }
            let families =
                unsafe { instance.get_physical_device_queue_family_properties(physical) };
            let Some(queues) = select_queues(physical, &families, window)? else {
                continue;
            };
            let mut a = vk::PhysicalDeviceVulkan11Features::default();
            let mut b = vk::PhysicalDeviceVulkan12Features::default();
            let mut c = vk::PhysicalDeviceVulkan13Features::default();
            let mut id = vk::PhysicalDevicePresentIdFeaturesKHR::default();
            let mut wait = vk::PhysicalDevicePresentWaitFeaturesKHR::default();
            let mut maintenance = vk::PhysicalDeviceSwapchainMaintenance1FeaturesEXT::default();
            let mut clip = vk::PhysicalDeviceDepthClipControlFeaturesEXT::default();
            let mut provoking = vk::PhysicalDeviceProvokingVertexFeaturesEXT::default();
            let mut mesh = vk::PhysicalDeviceMeshShaderFeaturesEXT::default();
            let mut index8 = vk::PhysicalDeviceIndexTypeUint8FeaturesEXT::default();
            let mut offsets = native_vk::maintenance8::Features::default();
            let mut matrix = vk::PhysicalDeviceCooperativeMatrixFeaturesKHR::default();
            let mut scene = crate::scene::features::Query::new(available);
            let mut features = vk::PhysicalDeviceFeatures2::default()
                .push_next(&mut a)
                .push_next(&mut b)
                .push_next(&mut c);
            if available(ext::depth_clip_control::NAME) {
                features = features.push_next(&mut clip);
            }
            if available(khr::cooperative_matrix::NAME) {
                features = features.push_next(&mut matrix);
            }
            if available(ext::provoking_vertex::NAME) {
                features = features.push_next(&mut provoking);
            }
            if available(ext::mesh_shader::NAME) {
                features = features.push_next(&mut mesh);
            }
            if available(ext::index_type_uint8::NAME) {
                features = features.push_next(&mut index8);
            }
            if available(native_vk::maintenance8::NAME) {
                features = features.push_next(&mut offsets);
            }
            if scene.supported[1] {
                features = features.push_next(&mut scene.derivatives);
            }
            if scene.supported[2] {
                features = features.push_next(&mut scene.mixed);
            }
            if window.is_some() {
                features = features
                    .push_next(&mut id)
                    .push_next(&mut wait)
                    .push_next(&mut maintenance)
            }
            unsafe { instance.get_physical_device_features2(physical, &mut features) };
            let mut core = features.features;
            let mut fsr = scene.enabled(&core, &b, &c, &p11, &p12);
            let mut mp = vk::PhysicalDeviceMeshShaderPropertiesEXT::default();
            if mesh.mesh_shader != 0 {
                unsafe {
                    instance.get_physical_device_properties2(
                        physical,
                        &mut vk::PhysicalDeviceProperties2::default().push_next(&mut mp),
                    )
                }
            }
            if c.synchronization2 == 0
                || c.dynamic_rendering == 0
                || b.timeline_semaphore == 0
                || b.buffer_device_address == 0
                || core.shader_int64 == 0
                || core.fragment_stores_and_atomics == 0
                || core.vertex_pipeline_stores_and_atomics == 0
            {
                continue;
            }
            if window.is_some()
                && (id.present_id == 0
                    || wait.present_wait == 0
                    || maintenance.swapchain_maintenance1 == 0)
            {
                continue;
            }
            let caps = GpuCaps {
                core,
                limits: p.limits,
                subgroup_size: p11.subgroup_size,
                subgroup_stages: p11.subgroup_supported_stages,
                subgroup_operations: p11.subgroup_supported_operations,
                subgroup32_stages: if c.subgroup_size_control != 0
                    && p13.min_subgroup_size <= 32
                    && p13.max_subgroup_size >= 32
                {
                    p13.required_subgroup_size_stages
                } else {
                    vk::ShaderStageFlags::empty()
                },
                float16: b.shader_float16 != 0,
                int8: b.shader_int8 != 0,
                storage8: b.storage_buffer8_bit_access != 0,
                storage16: a.storage_buffer16_bit_access != 0,
                runtime_arrays: b.runtime_descriptor_array != 0,
                sampled_nonuniform: b.shader_sampled_image_array_non_uniform_indexing != 0,
                storage_nonuniform: b.shader_storage_image_array_non_uniform_indexing != 0,
                int64_buffer_atomics: b.shader_buffer_int64_atomics != 0,
                int64_shared_atomics: b.shader_shared_int64_atomics != 0,
                preserved_float16: b.shader_float16 != 0
                    && p12.shader_denorm_preserve_float16 != 0
                    && p12.shader_rounding_mode_rte_float16 != 0
                    && p12.denorm_behavior_independence
                        != vk::ShaderFloatControlsIndependence::NONE
                    && p12.rounding_mode_independence != vk::ShaderFloatControlsIndependence::NONE,
                denorm_flush_32: p12.shader_denorm_flush_to_zero_float32 != 0
                    && matches!(
                        p12.denorm_behavior_independence,
                        vk::ShaderFloatControlsIndependence::TYPE_32_ONLY
                            | vk::ShaderFloatControlsIndependence::ALL
                    ),
                mirror_clamp: b.sampler_mirror_clamp_to_edge != 0,
                dynamic_texture_offsets: offsets.enabled != 0,
                pipeline_cache_control: c.pipeline_creation_cache_control != 0,
                cooperative_matrix: matrix.cooperative_matrix != 0
                    && unsafe {
                        native_vk::graphics::supports_cooperative_f16(
                            entry, instance, physical, &b, &c,
                        )
                    },
                depth_clip_control: clip.depth_clip_control != 0,
                provoking_last: provoking.provoking_vertex_last != 0,
                mesh_shader: mesh.mesh_shader != 0,
                task_shader: mesh.task_shader != 0,
                mesh_groups: mp.max_mesh_work_group_count,
                mesh_group_total: mp.max_mesh_work_group_total_count,
                task_groups: mp.max_task_work_group_count,
                task_group_total: mp.max_task_work_group_total_count,
                index8: index8.index_type_uint8 != 0,
                timestamp_bits: if available(ext::calibrated_timestamps::NAME) {
                    families[queues.graphics as usize].timestamp_valid_bits
                } else {
                    0
                },
                fsr: fsr.as_ref().map(|f| f.facts.clone()),
            };
            // The query pNext pointers above must not survive into a new chain.
            let mut a = vk::PhysicalDeviceVulkan11Features::default()
                .shader_draw_parameters(a.shader_draw_parameters != 0)
                .storage_buffer16_bit_access(caps.storage16)
                .uniform_and_storage_buffer16_bit_access(
                    a.uniform_and_storage_buffer16_bit_access != 0,
                );
            let mut b = vk::PhysicalDeviceVulkan12Features::default()
                .buffer_device_address(true)
                .timeline_semaphore(true)
                .vulkan_memory_model(b.vulkan_memory_model != 0)
                .vulkan_memory_model_device_scope(b.vulkan_memory_model_device_scope != 0)
                .shader_int8(caps.int8)
                .shader_float16(caps.float16)
                .storage_buffer8_bit_access(caps.storage8)
                .uniform_and_storage_buffer8_bit_access(
                    b.uniform_and_storage_buffer8_bit_access != 0,
                )
                .runtime_descriptor_array(caps.runtime_arrays)
                .descriptor_indexing(b.descriptor_indexing != 0)
                .shader_sampled_image_array_non_uniform_indexing(caps.sampled_nonuniform)
                .shader_storage_image_array_non_uniform_indexing(caps.storage_nonuniform)
                .shader_uniform_texel_buffer_array_non_uniform_indexing(
                    b.shader_uniform_texel_buffer_array_non_uniform_indexing != 0,
                )
                .shader_storage_texel_buffer_array_non_uniform_indexing(
                    b.shader_storage_texel_buffer_array_non_uniform_indexing != 0,
                )
                .shader_buffer_int64_atomics(caps.int64_buffer_atomics)
                .shader_shared_int64_atomics(caps.int64_shared_atomics)
                .shader_subgroup_extended_types(b.shader_subgroup_extended_types != 0)
                .sampler_mirror_clamp_to_edge(caps.mirror_clamp)
                .scalar_block_layout(b.scalar_block_layout != 0)
                .separate_depth_stencil_layouts(b.separate_depth_stencil_layouts != 0);
            let mut c = vk::PhysicalDeviceVulkan13Features::default()
                .dynamic_rendering(true)
                .synchronization2(true)
                .pipeline_creation_cache_control(caps.pipeline_cache_control)
                .compute_full_subgroups(caps.cooperative_matrix)
                .subgroup_size_control(c.subgroup_size_control != 0)
                .maintenance4(c.maintenance4 != 0);
            let queue_infos = queues.create_infos();
            let mut names = Vec::new();
            if window.is_some() {
                names.extend(required.map(CStr::as_ptr));
            }
            if let Some(fsr) = &fsr {
                fsr.enable(&mut core, &mut b, &mut c)
                    .map_err(crate::scene::feature_error)?;
                names.extend(native_vk::scene::features::EXTENSIONS.map(CStr::as_ptr));
            }
            let mut info = vk::DeviceCreateInfo::default()
                .enabled_features(&core)
                .queue_create_infos(&queue_infos)
                .push_next(&mut a)
                .push_next(&mut b)
                .push_next(&mut c);
            if let Some(fsr) = &mut fsr {
                info = info
                    .push_next(&mut fsr.mixed)
                    .push_next(&mut fsr.derivatives);
            }
            let mut clip =
                vk::PhysicalDeviceDepthClipControlFeaturesEXT::default().depth_clip_control(true);
            let mut provoking =
                vk::PhysicalDeviceProvokingVertexFeaturesEXT::default().provoking_vertex_last(true);
            let mut mesh = vk::PhysicalDeviceMeshShaderFeaturesEXT::default()
                .mesh_shader(true)
                .task_shader(caps.task_shader);
            let mut index8 =
                vk::PhysicalDeviceIndexTypeUint8FeaturesEXT::default().index_type_uint8(true);
            let mut offsets = native_vk::maintenance8::Features::default();
            offsets.enabled = vk::TRUE;
            let mut matrix =
                vk::PhysicalDeviceCooperativeMatrixFeaturesKHR::default().cooperative_matrix(true);
            if caps.cooperative_matrix {
                names.push(khr::cooperative_matrix::NAME.as_ptr());
                info = info.push_next(&mut matrix);
            }
            eprintln!(
                "nvn: compute HMMA lowering = {}",
                if caps.cooperative_matrix {
                    "native F16 cooperative matrix (16x16x16, full subgroup 32)"
                } else {
                    "software (required tile, float controls or subgroup unsupported)"
                }
            );
            if caps.depth_clip_control {
                names.push(ext::depth_clip_control::NAME.as_ptr());
                info = info.push_next(&mut clip);
            }
            if caps.provoking_last {
                names.push(ext::provoking_vertex::NAME.as_ptr());
                info = info.push_next(&mut provoking);
            }
            if caps.mesh_shader {
                names.push(ext::mesh_shader::NAME.as_ptr());
                info = info.push_next(&mut mesh);
            }
            if caps.index8 {
                names.push(ext::index_type_uint8::NAME.as_ptr());
                info = info.push_next(&mut index8);
            }
            if caps.dynamic_texture_offsets {
                names.push(native_vk::maintenance8::NAME.as_ptr());
                info = info.push_next(&mut offsets);
            }
            if caps.timestamp_bits != 0 {
                names.push(ext::calibrated_timestamps::NAME.as_ptr());
            }
            let info = info.enabled_extension_names(&names);
            if window.is_some() {
                let mut id = vk::PhysicalDevicePresentIdFeaturesKHR::default().present_id(true);
                let mut wait =
                    vk::PhysicalDevicePresentWaitFeaturesKHR::default().present_wait(true);
                let mut maint = vk::PhysicalDeviceSwapchainMaintenance1FeaturesEXT::default()
                    .swapchain_maintenance1(true);
                let info = info
                    .push_next(&mut id)
                    .push_next(&mut wait)
                    .push_next(&mut maint);
                return Self::create(instance, physical, queues, p, caps, &info);
            }
            return Self::create(instance, physical, queues, p, caps, &info);
        }
        Err(Error::NoDevice(
            "requires discrete Radeon with Vulkan 1.3 native shader and queue features and matching presentation support",
        ))
    }
    fn create(
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
        queues: Queues,
        p: vk::PhysicalDeviceProperties,
        caps: GpuCaps,
        info: &vk::DeviceCreateInfo,
    ) -> Result<Self, Error> {
        let device = unsafe { instance.create_device(physical, info, None) }?;
        Ok(Self {
            device,
            physical,
            family: queues.graphics,
            present: queues.present,
            caps,
            heaps: unsafe { instance.get_physical_device_memory_properties(physical) },
            name: unsafe { CStr::from_ptr(p.device_name.as_ptr()) }
                .to_string_lossy()
                .into_owned(),
        })
    }
}

struct Queues {
    graphics: u32,
    /// (family, queue index); graphics always owns index zero of its family.
    present: Option<(u32, u32)>,
}

impl Queues {
    fn create_infos(&self) -> Vec<vk::DeviceQueueCreateInfo<'static>> {
        let family = self.graphics;
        let two_in_family = self.present == Some((family, 1));
        let mut infos = vec![
            vk::DeviceQueueCreateInfo::default()
                .queue_family_index(family)
                .queue_priorities(if two_in_family { &[1.0, 1.0] } else { &[1.0] }),
        ];
        if let Some((present_family, _)) = self.present
            && present_family != family
        {
            infos.push(
                vk::DeviceQueueCreateInfo::default()
                    .queue_family_index(present_family)
                    .queue_priorities(&[1.0]),
            );
        }
        infos
    }
}

fn select_queues(
    physical: vk::PhysicalDevice,
    families: &[vk::QueueFamilyProperties],
    window: Option<&WindowSurface>,
) -> Result<Option<Queues>, Error> {
    let Some(gfx) = families.iter().position(|f| {
        f.queue_count != 0
            && f.queue_flags
                .contains(vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE)
    }) else {
        return Ok(None);
    };
    let graphics = gfx as u32;
    let Some(window) = window else {
        return Ok(Some(Queues {
            graphics,
            present: None,
        }));
    };
    let gfx_can_present = window.supports(physical, graphics)?;
    if gfx_can_present && families[gfx].queue_count >= 2 {
        return Ok(Some(Queues {
            graphics,
            present: Some((graphics, 1)),
        }));
    }
    for (i, family) in families.iter().enumerate() {
        if i != gfx && family.queue_count != 0 && window.supports(physical, i as u32)? {
            return Ok(Some(Queues {
                graphics,
                present: Some((i as u32, 0)),
            }));
        }
    }
    Ok(gfx_can_present.then_some(Queues {
        graphics,
        present: Some((graphics, 0)),
    }))
}
