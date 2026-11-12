//! Logical device, queue, and command pool.

use ash::vk;

use super::adapter::Adapter;
use super::instance::Loaded;
use crate::error::Error;

pub(super) struct Logical {
    pub(super) limits: vk::PhysicalDeviceLimits,
    pub(super) core_features: vk::PhysicalDeviceFeatures,
    pub(super) shader_float16: bool,
    pub(super) shader_int8: bool,
    pub(super) storage_buffer8: bool,
    pub(super) storage_buffer16: bool,
    pub(super) shader_stencil_export: bool,
    pub(super) maintenance5: bool,
    pub(super) texel_alignment: [u64; 2],
    pub(super) texel_single_alignment: [bool; 2],
    pub(super) buffer_int64_atomics: bool,
    pub(super) shared_int64_atomics: bool,
    pub(super) device: ash::Device,
    pub(super) device_fault: Option<super::device_fault::Monitor>,
    pub(super) queue: vk::Queue,
    pub(super) family: u32,
    pub(super) pool: vk::CommandPool,
    pub(super) swapchain: ash::khr::swapchain::Device,
    pub(super) view_2d: bool,
    pub(super) provoking_last: bool,
    pub(super) mesh: Option<ash::ext::mesh_shader::Device>,
    pub(super) task: bool,
    pub(super) primitive_rate_mesh: bool,
    pub(super) draw_indirect_count: bool,
    pub(super) draw_indirect_first_instance: bool,
    pub(super) index_type_uint8: bool,
    pub(super) depth_clip_control: bool,
    pub(super) calibrated_timestamps: bool,
    pub(super) memory_budget: bool,
    pub(super) host_import: Option<ash::ext::external_memory_host::Device>,
    pub(super) host_import_alignment: Option<u64>,
    pub(super) cooperative_matrix: bool,
    pub(super) buffer_device_address: bool,
    pub(super) native_subgroup_size: u32,
    pub(super) native_subgroup_stages: vk::ShaderStageFlags,
    pub(super) native_subgroup_operations: vk::SubgroupFeatureFlags,
    pub(super) native_subgroup32_stages: vk::ShaderStageFlags,
    pub(super) native_shader_stages: vk::ShaderStageFlags,
    pub(super) null_descriptor: bool,
    pub(super) native_bindless: bool,
    pub(super) native_graphics: Option<super::native_graphics::Native>,
    pub(super) shader_draw_parameters: bool,
    pub(super) sampler_anisotropy: bool,
    pub(super) sampler_mirror_clamp_to_edge: bool,
    pub(super) sampler_anisotropy_floor: f32,
    pub(super) shader_libraries: super::game::graphics::libraries::Cache,
    pub(super) shading_rate: Option<super::shading_rate::Capabilities>,
    pub(super) attachment_feedback: bool,
    pub(super) pipeline_cache: super::pipeline_cache::PipelineCache,
    pub(super) pipeline_capture: Option<super::pipeline_capture::Capture>,
}

impl Logical {
    pub(super) fn open(
        loaded: &Loaded,
        adapter: &Adapter,
        cache_directory: Option<&std::path::Path>,
    ) -> Result<Self, Error> {
        let available = unsafe {
            loaded
                .instance()
                .enumerate_device_extension_properties(adapter.physical)
        }
        .map_err(open_err)?;
        let has = |name: &std::ffi::CStr| {
            available.iter().any(|extension| unsafe { std::ffi::CStr::from_ptr(extension.extension_name.as_ptr()) } == name)
        };
        let mut fault_features = super::device_fault::Features::default();
        if has(super::device_fault::NAME) {
            unsafe {
                loaded.instance().get_physical_device_features2(
                    adapter.physical,
                    &mut vk::PhysicalDeviceFeatures2::default().push_next(&mut fault_features),
                );
            }
        }
        let fault_reporting = fault_features.device_fault != 0;
        let masked_fault_reporting = fault_reporting && fault_features.report_masked != 0;
        let lost_on_masked = fault_reporting && fault_features.lost_on_masked != 0;
        fault_features.vendor_binary = 0;
        fault_features.p_next = std::ptr::null_mut();
        if !masked_fault_reporting {
            eprintln!(
                "vk: masked KHR device fault reports unavailable; native reset-observer capability is checked separately"
            );
        }
        let capture_request = super::pipeline_capture::Request::from_env()?;
        let mut capture_features =
            vk::PhysicalDevicePipelineExecutablePropertiesFeaturesKHR::default();
        if capture_request.is_some() {
            if !has(ash::khr::pipeline_executable_properties::NAME) {
                return Err(Error::Unsupported);
            }
            unsafe {
                loaded.instance().get_physical_device_features2(
                    adapter.physical,
                    &mut vk::PhysicalDeviceFeatures2::default().push_next(&mut capture_features),
                );
            }
            if capture_features.pipeline_executable_info == 0 {
                return Err(Error::Unsupported);
            }
        }
        let mut provoking = vk::PhysicalDeviceProvokingVertexFeaturesEXT::default();
        let mut mesh = vk::PhysicalDeviceMeshShaderFeaturesEXT::default();
        let mut clip = vk::PhysicalDeviceDepthClipControlFeaturesEXT::default();
        let has_feedback = has(ash::ext::attachment_feedback_loop_layout::NAME);
        let mut feedback = vk::PhysicalDeviceAttachmentFeedbackLoopLayoutFeaturesEXT::default();
        let has_robustness2 = has(ash::ext::robustness2::NAME);
        let mut robustness2 = vk::PhysicalDeviceRobustness2FeaturesEXT::default();
        // Query the extension feature explicitly; device capability may differ
        // from the instance's supported API version.
        let mut index8 = vk::PhysicalDeviceIndexTypeUint8FeaturesEXT::default();
        let has_index8 = has(ash::ext::index_type_uint8::NAME);
        let mut supported11 = vk::PhysicalDeviceVulkan11Features::default();
        let mut supported12 = vk::PhysicalDeviceVulkan12Features::default();
        let mut supported13 = vk::PhysicalDeviceVulkan13Features::default();
        let has_maintenance5 = has(ash::khr::maintenance5::NAME);
        let mut maintenance5_query = vk::PhysicalDeviceMaintenance5FeaturesKHR::default();
        let mut matrix = vk::PhysicalDeviceCooperativeMatrixFeaturesKHR::default();
        let has_matrix = has(ash::khr::cooperative_matrix::NAME);
        let mut query = vk::PhysicalDeviceFeatures2::default()
            .push_next(&mut supported11)
            .push_next(&mut supported12)
            .push_next(&mut supported13);
        if has_matrix {
            query = query.push_next(&mut matrix);
        }
        if has_maintenance5 {
            query = query.push_next(&mut maintenance5_query);
        }
        let has_provoking = has(ash::ext::provoking_vertex::NAME);
        let has_mesh = has(ash::ext::mesh_shader::NAME);
        let shader_stencil_export = has(c"VK_EXT_shader_stencil_export");
        let has_clip = has(ash::ext::depth_clip_control::NAME);
        let calibrated_timestamps = has(ash::ext::calibrated_timestamps::NAME);
        let memory_budget = has(ash::ext::memory_budget::NAME);
        let host_import_alignment = if has(ash::ext::external_memory_host::NAME) {
            let mut host = vk::PhysicalDeviceExternalMemoryHostPropertiesEXT::default();
            let mut properties = vk::PhysicalDeviceProperties2::default().push_next(&mut host);
            unsafe {
                loaded
                    .instance()
                    .get_physical_device_properties2(adapter.physical, &mut properties)
            };
            let alignment = host.min_imported_host_pointer_alignment;
            (alignment.is_power_of_two() && usize::try_from(alignment).is_ok()).then_some(alignment)
        } else {
            None
        };
        eprintln!("vk host import: alignment={host_import_alignment:?}");
        if has_provoking {
            query = query.push_next(&mut provoking);
        }
        if has_mesh {
            query = query.push_next(&mut mesh);
        }
        if has_clip {
            query = query.push_next(&mut clip);
        }
        if has_index8 {
            query = query.push_next(&mut index8);
        }
        if has_feedback {
            query = query.push_next(&mut feedback);
        }
        if has_robustness2 {
            query = query.push_next(&mut robustness2);
        }
        unsafe {
            loaded
                .instance()
                .get_physical_device_features2(adapter.physical, &mut query)
        };
        let queried_core = query.features;
        let shader_int64 = queried_core.shader_int64 != 0;
        let maintenance5_enabled = has_maintenance5 && maintenance5_query.maintenance5 != 0;
        let mut subgroup = vk::PhysicalDeviceSubgroupProperties::default();
        let mut subgroup_control = vk::PhysicalDeviceSubgroupSizeControlProperties::default();
        let mut texel_alignment = vk::PhysicalDeviceTexelBufferAlignmentProperties::default();
        unsafe {
            loaded.instance().get_physical_device_properties2(
                adapter.physical,
                &mut vk::PhysicalDeviceProperties2::default()
                    .push_next(&mut subgroup)
                    .push_next(&mut subgroup_control)
                    .push_next(&mut texel_alignment),
            );
        }
        let native_subgroup32 = supported13.subgroup_size_control != 0
            && subgroup_control.min_subgroup_size <= 32
            && subgroup_control.max_subgroup_size >= 32;
        let native_subgroup32_stages = if native_subgroup32 {
            subgroup_control.required_subgroup_size_stages
        } else {
            vk::ShaderStageFlags::empty()
        };
        let provoking_last = has_provoking && provoking.provoking_vertex_last != 0;
        let attachment_feedback = has_feedback && feedback.attachment_feedback_loop_layout != 0;
        let null_descriptor = has_robustness2 && robustness2.null_descriptor != 0;
        eprintln!(
            "vk: native null image descriptors enabled={null_descriptor}; no dummy-image fallback"
        );
        eprintln!(
            "vk: native attachment feedback loops enabled={attachment_feedback}; unavailable overlapping draws fail explicitly"
        );
        let mesh_enabled = has_mesh && mesh.mesh_shader != 0;
        let task = mesh_enabled && mesh.task_shader != 0;
        let mut native_shader_stages = vk::ShaderStageFlags::VERTEX
            | vk::ShaderStageFlags::FRAGMENT
            | vk::ShaderStageFlags::COMPUTE;
        if queried_core.geometry_shader != 0 {
            native_shader_stages |= vk::ShaderStageFlags::GEOMETRY;
        }
        if queried_core.tessellation_shader != 0 {
            native_shader_stages |= vk::ShaderStageFlags::TESSELLATION_CONTROL
                | vk::ShaderStageFlags::TESSELLATION_EVALUATION;
        }
        if mesh_enabled {
            native_shader_stages |= vk::ShaderStageFlags::MESH_EXT;
        }
        if task {
            native_shader_stages |= vk::ShaderStageFlags::TASK_EXT;
        }
        eprintln!(
            "vk: direct native shader stages={native_shader_stages:?} default_subgroup={} required_wave32_stages={native_subgroup32_stages:?}; unsupported stages require explicit compiler subwarp semantics, not an assumed wave size",
            subgroup.subgroup_size
        );
        let depth_clip_control = has_clip && clip.depth_clip_control != 0;
        let native_graphics = has(super::descriptor_heap::NAME)
            && has(ash::ext::graphics_pipeline_library::NAME)
            && has(ash::khr::pipeline_library::NAME)
            && has(ash::ext::extended_dynamic_state3::NAME)
            && has(ash::khr::maintenance5::NAME)
            && provoking_last
            && depth_clip_control
            && null_descriptor
            && supported12.buffer_device_address != 0
            && shader_int64
            && super::native_graphics::supported(loaded, adapter);
        eprintln!(
            "vk: layout-independent descriptor-heap/GPL capability={native_graphics}; normal graphics use the proven heap-monolithic correctness fallback, GPL library links diagnostic-only; unsupported devices retain descriptor-set monolithic pipelines"
        );
        let index_type_uint8 = has_index8 && index8.index_type_uint8 != 0;
        if index_type_uint8 {
            eprintln!("vk: native uint8 indices enabled (restart index 0xff)");
        } else {
            eprintln!("vk: native uint8 indices unavailable; NVN uses CPU uint16 widening");
        }
        let cooperative_matrix = has_matrix
            && matrix.cooperative_matrix != 0
            && super::cooperative::compatible(loaded, adapter, &supported12, &supported13);
        if cooperative_matrix {
            eprintln!(
                "vk: native F16 cooperative matrix enabled (16x16x16, full subgroup 32); hardware accumulation order is not bit-identical to software FMA"
            );
        } else {
            eprintln!(
                "vk: native F16 cooperative matrix unavailable; using software matrix lowering"
            );
        }
        let mut extensions = vec![ash::khr::swapchain::NAME.as_ptr()];
        if fault_reporting {
            extensions.push(super::device_fault::NAME.as_ptr());
        }
        if maintenance5_enabled && !native_graphics {
            extensions.push(ash::khr::maintenance5::NAME.as_ptr());
        }
        if shader_stencil_export {
            extensions.push(c"VK_EXT_shader_stencil_export".as_ptr());
        }
        if capture_request.is_some() {
            extensions.push(ash::khr::pipeline_executable_properties::NAME.as_ptr());
        }
        if native_graphics {
            extensions.extend([
                super::descriptor_heap::NAME.as_ptr(),
                ash::ext::graphics_pipeline_library::NAME.as_ptr(),
                ash::khr::pipeline_library::NAME.as_ptr(),
                ash::ext::extended_dynamic_state3::NAME.as_ptr(),
                ash::khr::maintenance5::NAME.as_ptr(),
            ]);
        }
        if memory_budget {
            extensions.push(ash::ext::memory_budget::NAME.as_ptr());
        }
        if null_descriptor {
            extensions.push(ash::ext::robustness2::NAME.as_ptr());
        }
        if attachment_feedback {
            extensions.push(ash::ext::attachment_feedback_loop_layout::NAME.as_ptr());
        }
        let shading_rate = has(ash::khr::fragment_shading_rate::NAME)
            .then(|| super::shading_rate::query(loaded, adapter))
            .flatten();
        let primitive_rate_mesh = mesh_enabled
            && mesh.primitive_fragment_shading_rate_mesh_shader != 0
            && shading_rate.as_ref().is_some_and(|c| c.primitive);
        eprintln!("vk: native mesh primitive shading rate enabled={primitive_rate_mesh}");
        if shading_rate.is_some() {
            extensions.push(ash::khr::fragment_shading_rate::NAME.as_ptr());
        } else {
            eprintln!(
                "vk: native KHR shading-rate attachments unavailable; bound NVN shading-rate images will fail explicitly"
            );
        }
        if index_type_uint8 {
            extensions.push(ash::ext::index_type_uint8::NAME.as_ptr());
        }
        if cooperative_matrix {
            extensions.push(ash::khr::cooperative_matrix::NAME.as_ptr());
        }
        if host_import_alignment.is_some() {
            extensions.push(ash::ext::external_memory_host::NAME.as_ptr());
        }
        if calibrated_timestamps {
            extensions.push(ash::ext::calibrated_timestamps::NAME.as_ptr());
        }
        if provoking_last {
            extensions.push(ash::ext::provoking_vertex::NAME.as_ptr());
        }
        if mesh_enabled {
            extensions.push(ash::ext::mesh_shader::NAME.as_ptr());
        }
        if depth_clip_control {
            extensions.push(ash::ext::depth_clip_control::NAME.as_ptr());
        }
        if adapter.view_2d {
            extensions.push(ash::ext::image_2d_view_of_3d::NAME.as_ptr());
        }
        let mut rendering = vk::PhysicalDeviceVulkan13Features::default()
            .dynamic_rendering(true)
            .synchronization2(true)
            .subgroup_size_control(native_subgroup32)
            .compute_full_subgroups(supported13.compute_full_subgroups != 0);
        let native_bindless = supported12.runtime_descriptor_array != 0
            && supported12.shader_sampled_image_array_non_uniform_indexing != 0;
        eprintln!("vk: native sampled-image descriptor arrays enabled={native_bindless}");
        let mut timeline = vk::PhysicalDeviceVulkan12Features::default()
            .sampler_mirror_clamp_to_edge(supported12.sampler_mirror_clamp_to_edge != 0)
            .runtime_descriptor_array(native_bindless)
            .shader_sampled_image_array_non_uniform_indexing(native_bindless)
            .shader_storage_image_array_non_uniform_indexing(
                supported12.shader_storage_image_array_non_uniform_indexing != 0,
            )
            .shader_uniform_texel_buffer_array_dynamic_indexing(
                supported12.shader_uniform_texel_buffer_array_dynamic_indexing != 0,
            )
            .shader_storage_texel_buffer_array_dynamic_indexing(
                supported12.shader_storage_texel_buffer_array_dynamic_indexing != 0,
            )
            .shader_uniform_texel_buffer_array_non_uniform_indexing(
                supported12.shader_uniform_texel_buffer_array_non_uniform_indexing != 0,
            )
            .shader_storage_texel_buffer_array_non_uniform_indexing(
                supported12.shader_storage_texel_buffer_array_non_uniform_indexing != 0,
            )
            .buffer_device_address(supported12.buffer_device_address != 0)
            .timeline_semaphore(true)
            .draw_indirect_count(supported12.draw_indirect_count != 0)
            .shader_float16(supported12.shader_float16 != 0)
            .shader_subgroup_extended_types(supported12.shader_subgroup_extended_types != 0)
            .subgroup_broadcast_dynamic_id(supported12.subgroup_broadcast_dynamic_id != 0)
            .shader_buffer_int64_atomics(supported12.shader_buffer_int64_atomics != 0)
            .shader_shared_int64_atomics(supported12.shader_shared_int64_atomics != 0)
            .vulkan_memory_model(cooperative_matrix)
            .vulkan_memory_model_device_scope(cooperative_matrix)
            .shader_int8(supported12.shader_int8 != 0)
            .storage_buffer8_bit_access(supported12.storage_buffer8_bit_access != 0)
            .uniform_and_storage_buffer8_bit_access(
                supported12.uniform_and_storage_buffer8_bit_access != 0,
            )
            .shader_output_viewport_index(supported12.shader_output_viewport_index != 0)
            .shader_output_layer(supported12.shader_output_layer != 0);
        let mut provoking = vk::PhysicalDeviceProvokingVertexFeaturesEXT::default()
            .provoking_vertex_last(provoking_last);
        let mut mesh_features = vk::PhysicalDeviceMeshShaderFeaturesEXT::default()
            .mesh_shader(mesh_enabled)
            .task_shader(task)
            .primitive_fragment_shading_rate_mesh_shader(primitive_rate_mesh);
        let mut clip = vk::PhysicalDeviceDepthClipControlFeaturesEXT::default()
            .depth_clip_control(depth_clip_control);
        let mut index8 = vk::PhysicalDeviceIndexTypeUint8FeaturesEXT::default()
            .index_type_uint8(index_type_uint8);
        let mut view = vk::PhysicalDeviceImage2DViewOf3DFeaturesEXT::default()
            .image2_d_view_of3_d(true)
            .sampler2_d_view_of3_d(true);
        let supported = unsafe {
            loaded
                .instance()
                .get_physical_device_features(adapter.physical)
        };
        // The same core feature set is enabled below. Cache this policy once
        // per device, not once per sampler or descriptor encoding.
        let requested_anisotropy = match std::env::var("TOTK_ANISO") {
            Err(std::env::VarError::NotPresent) => 16,
            Ok(text) => text
                .trim()
                .parse::<i32>()
                .map_err(|_| {
                    eprintln!("vk: TOTK_ANISO must be an integer (0 keeps guest anisotropy)");
                    Error::Unsupported
                })?
                .clamp(0, 16),
            Err(_) => return Err(Error::Unsupported),
        };
        let sampler_anisotropy = supported.sampler_anisotropy != 0;
        let sampler_anisotropy_floor = if sampler_anisotropy {
            (requested_anisotropy as f32).min(adapter.limits.max_sampler_anisotropy)
        } else {
            0.0
        };
        eprintln!(
            "vk: sampler anisotropy floor={sampler_anisotropy_floor}x requested={requested_anisotropy}x enabled_device_feature={sampler_anisotropy}; normalized linear minification with a mip range only; higher guest requests preserved, TOTK_ANISO=0 opts out"
        );
        let mut draw_parameters = vk::PhysicalDeviceVulkan11Features::default()
            .shader_draw_parameters(supported11.shader_draw_parameters != 0)
            .storage_buffer16_bit_access(supported11.storage_buffer16_bit_access != 0)
            .uniform_and_storage_buffer16_bit_access(
                supported11.uniform_and_storage_buffer16_bit_access != 0,
            )
            .storage_push_constant16(supported11.storage_push_constant16 != 0);
        eprintln!(
            "vk: native shader draw parameters enabled={}",
            supported11.shader_draw_parameters != 0
        );
        let mut features = vk::PhysicalDeviceFeatures2::default()
            .features(supported)
            .push_next(&mut draw_parameters)
            .push_next(&mut rendering)
            .push_next(&mut timeline);
        if fault_reporting {
            features = features.push_next(&mut fault_features);
        }
        if capture_request.is_some() {
            features = features.push_next(&mut capture_features);
        }
        let mut heap_features = super::descriptor_heap::Features::default();
        heap_features.descriptor_heap = native_graphics.into();
        let mut library_features = vk::PhysicalDeviceGraphicsPipelineLibraryFeaturesEXT::default()
            .graphics_pipeline_library(native_graphics);
        let mut maintenance5 =
            vk::PhysicalDeviceMaintenance5FeaturesKHR::default().maintenance5(maintenance5_enabled);
        let mut dynamic3 = vk::PhysicalDeviceExtendedDynamicState3FeaturesEXT::default()
            .extended_dynamic_state3_depth_clamp_enable(native_graphics)
            .extended_dynamic_state3_sample_mask(native_graphics)
            .extended_dynamic_state3_alpha_to_coverage_enable(native_graphics)
            .extended_dynamic_state3_polygon_mode(native_graphics)
            .extended_dynamic_state3_provoking_vertex_mode(native_graphics)
            .extended_dynamic_state3_depth_clip_negative_one_to_one(native_graphics);
        if native_graphics {
            features = features
                .push_next(&mut heap_features)
                .push_next(&mut library_features)
                .push_next(&mut maintenance5)
                .push_next(&mut dynamic3);
        } else if maintenance5_enabled {
            features = features.push_next(&mut maintenance5);
        }
        let mut null_features =
            vk::PhysicalDeviceRobustness2FeaturesEXT::default().null_descriptor(null_descriptor);
        if null_descriptor {
            features = features.push_next(&mut null_features);
        }
        let mut feedback_features =
            vk::PhysicalDeviceAttachmentFeedbackLoopLayoutFeaturesEXT::default()
                .attachment_feedback_loop_layout(attachment_feedback);
        if attachment_feedback {
            features = features.push_next(&mut feedback_features);
        }
        let mut matrix_features = vk::PhysicalDeviceCooperativeMatrixFeaturesKHR::default()
            .cooperative_matrix(cooperative_matrix);
        let mut rate_features = vk::PhysicalDeviceFragmentShadingRateFeaturesKHR::default()
            .pipeline_fragment_shading_rate(shading_rate.is_some())
            .primitive_fragment_shading_rate(shading_rate.as_ref().is_some_and(|c| c.primitive))
            .attachment_fragment_shading_rate(shading_rate.is_some());
        if shading_rate.is_some() {
            features = features.push_next(&mut rate_features);
        }
        if cooperative_matrix {
            features = features.push_next(&mut matrix_features);
        }
        if adapter.view_2d {
            features = features.push_next(&mut view);
        }
        if provoking_last {
            features = features.push_next(&mut provoking);
        }
        if mesh_enabled {
            features = features.push_next(&mut mesh_features);
        }
        if depth_clip_control {
            features = features.push_next(&mut clip);
        }
        if index_type_uint8 {
            features = features.push_next(&mut index8);
        }
        let priorities = [1.0f32];
        let queue_info = vk::DeviceQueueCreateInfo::default()
            .queue_family_index(adapter.family)
            .queue_priorities(&priorities);
        let info = vk::DeviceCreateInfo::default()
            .queue_create_infos(std::slice::from_ref(&queue_info))
            .enabled_extension_names(&extensions)
            .push_next(&mut features);
        let device = unsafe {
            loaded
                .instance()
                .create_device(adapter.physical, &info, None)
        }
        .map_err(open_err)?;
        let device_fault = match super::device_fault::Monitor::load(
            loaded.instance(),
            &device,
            adapter.physical,
            has(c"VK_EXT_physical_device_drm"),
            fault_reporting.then_some((masked_fault_reporting, lost_on_masked)),
        ) {
            Ok(monitor) => monitor,
            Err(error) => {
                unsafe { device.destroy_device(None) };
                return Err(error);
            }
        };
        let queue = unsafe { device.get_device_queue(adapter.family, 0) };
        let pool = command_pool(&device, adapter.family)?;
        let swapchain = ash::khr::swapchain::Device::new(loaded.instance(), &device);
        let pipeline_cache =
            super::pipeline_cache::PipelineCache::open(loaded, adapter, &device, cache_directory);
        let host_import = host_import_alignment
            .map(|_| ash::ext::external_memory_host::Device::new(loaded.instance(), &device));
        let mesh =
            mesh_enabled.then(|| ash::ext::mesh_shader::Device::new(loaded.instance(), &device));
        let native_graphics = if native_graphics {
            Some(super::native_graphics::Native::load(
                loaded,
                adapter,
                &device,
                shading_rate.is_some(),
            )?)
        } else {
            None
        };
        let pipeline_capture = capture_request
            .map(|request| super::pipeline_capture::Capture::new(request, loaded, &device));
        Ok(Self {
            limits: adapter.limits,
            core_features: supported,
            device_fault,
            shader_float16: supported12.shader_float16 != 0,
            shader_int8: supported12.shader_int8 != 0,
            storage_buffer8: supported12.storage_buffer8_bit_access != 0,
            storage_buffer16: supported11.storage_buffer16_bit_access != 0,
            shader_stencil_export,
            maintenance5: maintenance5_enabled,
            texel_alignment: [
                texel_alignment.uniform_texel_buffer_offset_alignment_bytes,
                texel_alignment.storage_texel_buffer_offset_alignment_bytes,
            ],
            texel_single_alignment: [
                texel_alignment.uniform_texel_buffer_offset_single_texel_alignment != 0,
                texel_alignment.storage_texel_buffer_offset_single_texel_alignment != 0,
            ],
            buffer_int64_atomics: supported12.shader_buffer_int64_atomics != 0,
            shared_int64_atomics: supported12.shader_shared_int64_atomics != 0,
            device,
            queue,
            family: adapter.family,
            pool,
            swapchain,
            view_2d: adapter.view_2d,
            provoking_last,
            mesh,
            task,
            primitive_rate_mesh,
            draw_indirect_count: supported12.draw_indirect_count != 0,
            draw_indirect_first_instance: supported.draw_indirect_first_instance != 0,
            index_type_uint8,
            depth_clip_control,
            calibrated_timestamps,
            memory_budget,
            host_import,
            host_import_alignment,
            cooperative_matrix,
            buffer_device_address: supported12.buffer_device_address != 0
                && supported.shader_int64 != 0,
            native_subgroup_size: subgroup.subgroup_size,
            native_subgroup_stages: subgroup.supported_stages,
            native_subgroup_operations: subgroup.supported_operations,
            native_subgroup32_stages,
            native_shader_stages,
            null_descriptor,
            native_bindless,
            native_graphics,
            shader_draw_parameters: supported11.shader_draw_parameters != 0,
            sampler_anisotropy,
            sampler_mirror_clamp_to_edge: supported12.sampler_mirror_clamp_to_edge != 0,
            sampler_anisotropy_floor,
            shader_libraries: Default::default(),
            shading_rate,
            attachment_feedback,
            pipeline_cache,
            pipeline_capture,
        })
    }

    pub(super) fn destroy(&self) {
        self.shader_libraries.destroy(&self.device);
        self.pipeline_cache.destroy(&self.device);
        unsafe {
            self.device.destroy_command_pool(self.pool, None);
            self.device.destroy_device(None);
        }
    }
}

fn command_pool(device: &ash::Device, family: u32) -> Result<vk::CommandPool, Error> {
    let info = vk::CommandPoolCreateInfo::default()
        .queue_family_index(family)
        .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER);
    unsafe { device.create_command_pool(&info, None) }.map_err(open_err)
}

fn open_err(result: vk::Result) -> Error {
    eprintln!("vk logical device: {result:?}");
    Error::Device
}
