//! Logical device, queue, and command pool.

mod device;
mod float_controls;
mod maintenance8;
mod policy;
use ash::vk;
pub(super) use device::Logical;
use device::command_pool;

use super::adapter::Adapter;
use super::instance::Loaded;
use crate::error::Error;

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
        let (mut fault_features, fault_reporting, masked_fault_reporting, lost_on_masked) =
            super::device_fault::query(loaded, adapter.physical, has(super::device_fault::NAME));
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
        let mut maintenance8 =
            maintenance8::query(loaded, adapter.physical, has(maintenance8::NAME));
        let dynamic_texture_offsets = maintenance8.enabled != 0;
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
        let preserved_float16 =
            float_controls::preserved_float16(loaded, adapter, supported12.shader_float16 != 0);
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
        let shading_rate = has(ash::khr::fragment_shading_rate::NAME)
            .then(|| super::shading_rate::query(loaded, adapter))
            .flatten();
        let primitive_rate_mesh = mesh_enabled
            && mesh.primitive_fragment_shading_rate_mesh_shader != 0
            && shading_rate.as_ref().is_some_and(|c| c.primitive);
        eprintln!("vk: native mesh primitive shading rate enabled={primitive_rate_mesh}");
        if shading_rate.is_none() {
            eprintln!(
                "vk: native KHR shading-rate attachments unavailable; bound NVN shading-rate images will fail explicitly"
            );
        }
        let extensions: Vec<_> = [
            (true, ash::khr::swapchain::NAME),
            (dynamic_texture_offsets, maintenance8::NAME),
            (fault_reporting, super::device_fault::NAME),
            (
                maintenance5_enabled && !native_graphics,
                ash::khr::maintenance5::NAME,
            ),
            (shader_stencil_export, c"VK_EXT_shader_stencil_export"),
            (
                capture_request.is_some(),
                ash::khr::pipeline_executable_properties::NAME,
            ),
            (memory_budget, ash::ext::memory_budget::NAME),
            (null_descriptor, ash::ext::robustness2::NAME),
            (
                attachment_feedback,
                ash::ext::attachment_feedback_loop_layout::NAME,
            ),
            (index_type_uint8, ash::ext::index_type_uint8::NAME),
            (cooperative_matrix, ash::khr::cooperative_matrix::NAME),
            (
                host_import_alignment.is_some(),
                ash::ext::external_memory_host::NAME,
            ),
            (calibrated_timestamps, ash::ext::calibrated_timestamps::NAME),
            (provoking_last, ash::ext::provoking_vertex::NAME),
            (mesh_enabled, ash::ext::mesh_shader::NAME),
            (depth_clip_control, ash::ext::depth_clip_control::NAME),
            (adapter.view_2d, ash::ext::image_2d_view_of_3d::NAME),
            (native_graphics, super::descriptor_heap::NAME),
            (native_graphics, ash::ext::graphics_pipeline_library::NAME),
            (native_graphics, ash::khr::pipeline_library::NAME),
            (native_graphics, ash::ext::extended_dynamic_state3::NAME),
            (native_graphics, ash::khr::maintenance5::NAME),
            (
                shading_rate.is_some(),
                ash::khr::fragment_shading_rate::NAME,
            ),
        ]
        .into_iter()
        .filter_map(|(enabled, name)| enabled.then_some(name.as_ptr()))
        .collect();
        let mut rendering = policy::v13(&supported13, native_subgroup32);
        let native_bindless = supported12.runtime_descriptor_array != 0
            && supported12.shader_sampled_image_array_non_uniform_indexing != 0;
        eprintln!("vk: native sampled-image descriptor arrays enabled={native_bindless}");
        let mut timeline = policy::v12(&supported12, native_bindless, cooperative_matrix);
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
        let (sampler_anisotropy, sampler_anisotropy_floor) =
            policy::anisotropy(&supported, adapter.limits.max_sampler_anisotropy)?;
        let mut draw_parameters = policy::v11(&supported11);
        eprintln!(
            "vk: native shader draw parameters enabled={}",
            supported11.shader_draw_parameters != 0
        );
        let mut features = vk::PhysicalDeviceFeatures2::default()
            .features(supported)
            .push_next(&mut draw_parameters)
            .push_next(&mut rendering)
            .push_next(&mut timeline);
        if dynamic_texture_offsets {
            features = features.push_next(&mut maintenance8);
        }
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
        eprintln!(
            "vk: host query reset={} (unsupported devices end rendering before GPU query resets)",
            supported12.host_query_reset != 0
        );
        Ok(Self {
            limits: adapter.limits,
            core_features: supported,
            device_fault,
            shader_float16: supported12.shader_float16 != 0,
            preserved_float16,
            shader_int8: supported12.shader_int8 != 0,
            storage_buffer8: supported12.storage_buffer8_bit_access != 0,
            storage_buffer16: supported11.storage_buffer16_bit_access != 0,
            shader_stencil_export,
            maintenance5: maintenance5_enabled,
            dynamic_texture_offsets,
            pipeline_cache_control: supported13.pipeline_creation_cache_control != 0,
            host_query_reset: supported12.host_query_reset != 0,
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
}

fn open_err(result: vk::Result) -> Error {
    eprintln!("vk logical device: {result:?}");
    Error::Device
}
