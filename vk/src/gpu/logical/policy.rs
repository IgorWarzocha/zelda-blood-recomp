//! Logical-device feature requests, extension lists, format cache, and sampler policy.
use crate::Error;
use ash::vk;
use std::{collections::HashMap, sync::Mutex};

pub(super) fn fsr(
    loaded: &super::Loaded,
    adapter: &super::Adapter,
) -> Result<(fsr::features::Requirements, bool), Error> {
    let requirements =
        unsafe { fsr::features::Requirements::query(loaded.instance(), adapter.physical) }
            .map_err(|err| {
                eprintln!("vk: FSR capability query: {err}");
                Error::Device
            })?;
    let missing = fsr::missing(&requirements.facts);
    let enabled = missing.is_none();
    eprintln!(
        "vk: FSR SDK 4.1.2 enabled={enabled} fp8_features={} missing={missing:?}",
        requirements.facts.fp8
    );
    Ok((requirements, enabled))
}

pub(super) fn select<'a>(
    features: vk::PhysicalDeviceFeatures2<'a>,
    enabled: bool,
    feature: &'a mut impl vk::ExtendsPhysicalDeviceFeatures2,
) -> vk::PhysicalDeviceFeatures2<'a> {
    if enabled {
        features.push_next(feature)
    } else {
        features
    }
}

pub(super) fn capture_features(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
    requested: bool,
    available: bool,
) -> Result<vk::PhysicalDevicePipelineExecutablePropertiesFeaturesKHR<'static>, Error> {
    let mut features = vk::PhysicalDevicePipelineExecutablePropertiesFeaturesKHR::default();
    if requested {
        if !available {
            return Err(Error::Unsupported);
        }
        unsafe {
            instance.get_physical_device_features2(
                physical,
                &mut vk::PhysicalDeviceFeatures2::default().push_next(&mut features),
            );
        }
        if features.pipeline_executable_info == 0 {
            return Err(Error::Unsupported);
        }
    }
    Ok(features)
}

pub(super) fn v13(
    supported13: &vk::PhysicalDeviceVulkan13Features<'_>,
    native_subgroup32: bool,
) -> vk::PhysicalDeviceVulkan13Features<'static> {
    vk::PhysicalDeviceVulkan13Features::default()
        .dynamic_rendering(true)
        .synchronization2(true)
        .pipeline_creation_cache_control(supported13.pipeline_creation_cache_control != 0)
        .subgroup_size_control(native_subgroup32)
        .compute_full_subgroups(supported13.compute_full_subgroups != 0)
}

pub(super) fn v12(
    supported12: &vk::PhysicalDeviceVulkan12Features<'_>,
    native_bindless: bool,
) -> vk::PhysicalDeviceVulkan12Features<'static> {
    let host_query_reset = supported12.host_query_reset != 0;
    eprintln!(
        "vk: host query reset={host_query_reset} (unsupported devices end rendering before GPU query resets)"
    );
    vk::PhysicalDeviceVulkan12Features::default()
        .host_query_reset(host_query_reset)
        .sampler_filter_minmax(supported12.sampler_filter_minmax != 0)
        .sampler_mirror_clamp_to_edge(supported12.sampler_mirror_clamp_to_edge != 0)
        .runtime_descriptor_array(native_bindless)
        .descriptor_binding_partially_bound(
            native_bindless && supported12.descriptor_binding_partially_bound != 0,
        )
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
        .vulkan_memory_model(supported12.vulkan_memory_model != 0)
        .vulkan_memory_model_device_scope(
            supported12.vulkan_memory_model != 0
                && supported12.vulkan_memory_model_device_scope != 0,
        )
        .shader_int8(supported12.shader_int8 != 0)
        .storage_buffer8_bit_access(supported12.storage_buffer8_bit_access != 0)
        .uniform_and_storage_buffer8_bit_access(
            supported12.uniform_and_storage_buffer8_bit_access != 0,
        )
        .shader_output_viewport_index(supported12.shader_output_viewport_index != 0)
        .shader_output_layer(supported12.shader_output_layer != 0)
}

pub(super) fn v11(
    supported11: &vk::PhysicalDeviceVulkan11Features<'_>,
) -> vk::PhysicalDeviceVulkan11Features<'static> {
    vk::PhysicalDeviceVulkan11Features::default()
        .shader_draw_parameters(supported11.shader_draw_parameters != 0)
        .storage_buffer16_bit_access(supported11.storage_buffer16_bit_access != 0)
        .uniform_and_storage_buffer16_bit_access(
            supported11.uniform_and_storage_buffer16_bit_access != 0,
        )
        .storage_push_constant16(supported11.storage_push_constant16 != 0)
}

pub(super) fn anisotropy(
    enabled: &vk::PhysicalDeviceFeatures,
    max_anisotropy: f32,
) -> Result<f32, Error> {
    let requested_anisotropy = match std::env::var("TOTK_ANISO") {
        Err(std::env::VarError::NotPresent) => 0,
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
    let sampler_anisotropy = enabled.sampler_anisotropy != 0;
    let sampler_anisotropy_floor = if sampler_anisotropy {
        (requested_anisotropy as f32).min(max_anisotropy)
    } else {
        0.0
    };
    eprintln!(
        "vk: sampler anisotropy floor={sampler_anisotropy_floor}x requested={requested_anisotropy}x enabled_device_feature={sampler_anisotropy}; normalized non-comparison linear filters with a mip range only; higher guest requests preserved, TOTK_ANISO=0 opts out"
    );
    Ok(sampler_anisotropy_floor)
}

pub(super) mod extensions {
    //! Enabled extension names are one immutable device-creation product.
    pub(in crate::gpu::logical) struct Enabled {
        pub dynamic_texture_offsets: bool,
        pub maintenance10: bool,
        pub fault_reporting: bool,
        pub maintenance5_enabled: bool,
        pub native_graphics: bool,
        pub shader_stencil_export: bool,
        pub capture: bool,
        pub memory_budget: bool,
        pub null_descriptor: bool,
        pub attachment_feedback: bool,
        pub index_type_uint8: bool,
        pub cooperative_matrix: bool,
        pub host_import: bool,
        pub dma_buf_storage: bool,
        pub calibrated_timestamps: bool,
        pub provoking_last: bool,
        pub mesh: bool,
        pub conditional_rendering: bool,
        pub depth_clip_control: bool,
        pub view_2d: bool,
        pub dynamic_vertex_input: bool,
        pub extended_dynamic_state2: bool,
        pub extended_dynamic_state3: bool,
        pub pipeline_library: bool,
        pub graphics_pipeline_library: bool,
        pub dynamic_rendering_local_read: bool,
        pub shading_rate: bool,
        pub generated_commands: bool,
    }

    impl Enabled {
        pub(in crate::gpu::logical) fn names(self) -> Vec<*const std::ffi::c_char> {
            [
                (true, ash::khr::swapchain::NAME),
                (self.dynamic_texture_offsets, crate::gpu::maintenance8::NAME),
                (self.maintenance10, super::super::depth_copy::NAME),
                (self.fault_reporting, crate::gpu::device_fault::NAME),
                (
                    self.maintenance5_enabled || self.native_graphics,
                    ash::khr::maintenance5::NAME,
                ),
                (self.shader_stencil_export, c"VK_EXT_shader_stencil_export"),
                (self.capture, ash::khr::pipeline_executable_properties::NAME),
                (self.memory_budget, ash::ext::memory_budget::NAME),
                (self.null_descriptor, ash::ext::robustness2::NAME),
                (
                    self.attachment_feedback,
                    ash::ext::attachment_feedback_loop_layout::NAME,
                ),
                (self.index_type_uint8, ash::ext::index_type_uint8::NAME),
                (self.cooperative_matrix, ash::khr::cooperative_matrix::NAME),
                (self.host_import, ash::ext::external_memory_host::NAME),
                (self.dma_buf_storage, ash::khr::external_memory_fd::NAME),
                (
                    self.dma_buf_storage,
                    ash::ext::external_memory_dma_buf::NAME,
                ),
                (
                    self.calibrated_timestamps,
                    ash::ext::calibrated_timestamps::NAME,
                ),
                (self.provoking_last, ash::ext::provoking_vertex::NAME),
                (self.mesh, ash::ext::mesh_shader::NAME),
                (
                    self.conditional_rendering,
                    ash::ext::conditional_rendering::NAME,
                ),
                (self.depth_clip_control, ash::ext::depth_clip_control::NAME),
                (self.view_2d, ash::ext::image_2d_view_of_3d::NAME),
                (self.native_graphics, crate::gpu::descriptor_heap::NAME),
                (
                    self.dynamic_vertex_input,
                    ash::ext::vertex_input_dynamic_state::NAME,
                ),
                (
                    self.extended_dynamic_state2,
                    ash::ext::extended_dynamic_state2::NAME,
                ),
                (
                    self.extended_dynamic_state3,
                    ash::ext::extended_dynamic_state3::NAME,
                ),
                (self.pipeline_library, ash::khr::pipeline_library::NAME),
                (
                    self.graphics_pipeline_library,
                    ash::ext::graphics_pipeline_library::NAME,
                ),
                (
                    self.dynamic_rendering_local_read,
                    ash::khr::dynamic_rendering_local_read::NAME,
                ),
                (self.shading_rate, ash::khr::fragment_shading_rate::NAME),
                (self.generated_commands, super::super::generated::NAME),
            ]
            .into_iter()
            .filter_map(|(enabled, name)| enabled.then_some(name.as_ptr()))
            .collect()
        }
    }

    pub(in crate::gpu::logical) struct Available(Vec<ash::vk::ExtensionProperties>);
    impl Available {
        pub fn query(
            instance: &ash::Instance,
            physical: ash::vk::PhysicalDevice,
        ) -> Result<Self, crate::Error> {
            unsafe { instance.enumerate_device_extension_properties(physical) }
                .map(Self)
                .map_err(super::super::open_err)
        }

        pub fn has(&self, name: &std::ffi::CStr) -> bool {
            self.0.iter().any(|extension| unsafe {
                std::ffi::CStr::from_ptr(extension.extension_name.as_ptr()) == name
            })
        }
    }
}

pub(in crate::gpu) mod formats {
    //! Immutable physical-device capabilities, shared by admission and compilation.
    use super::{HashMap, Mutex, vk};

    #[derive(Clone, Copy, PartialEq, Eq, Hash)]
    struct ImageKey {
        format: vk::Format,
        kind: vk::ImageType,
        tiling: vk::ImageTiling,
        usage: vk::ImageUsageFlags,
        flags: vk::ImageCreateFlags,
    }

    pub(in crate::gpu) struct Formats {
        instance: ash::Instance,
        physical: vk::PhysicalDevice,
        formats: Mutex<HashMap<vk::Format, vk::FormatProperties>>,
        optimal2: Mutex<HashMap<vk::Format, vk::FormatFeatureFlags2>>,
        images: Mutex<HashMap<ImageKey, Result<vk::ImageFormatProperties, vk::Result>>>,
    }

    impl Formats {
        pub(in crate::gpu::logical) fn new(
            instance: &ash::Instance,
            physical: vk::PhysicalDevice,
        ) -> Self {
            Self {
                instance: instance.clone(),
                physical,
                formats: Mutex::new(HashMap::new()),
                optimal2: Mutex::new(HashMap::new()),
                images: Mutex::new(HashMap::new()),
            }
        }

        pub(in crate::gpu) fn format(&self, format: vk::Format) -> vk::FormatProperties {
            let mut cache = self.formats.lock().unwrap_or_else(|p| p.into_inner());
            *cache.entry(format).or_insert_with(|| unsafe {
                self.instance
                    .get_physical_device_format_properties(self.physical, format)
            })
        }

        pub(in crate::gpu) fn optimal_features2(
            &self,
            format: vk::Format,
        ) -> vk::FormatFeatureFlags2 {
            let mut cache = self.optimal2.lock().unwrap_or_else(|p| p.into_inner());
            *cache.entry(format).or_insert_with(|| {
                let mut features = vk::FormatProperties3::default();
                unsafe {
                    self.instance.get_physical_device_format_properties2(
                        self.physical,
                        format,
                        &mut vk::FormatProperties2::default().push_next(&mut features),
                    );
                }
                features.optimal_tiling_features
            })
        }

        pub(in crate::gpu) fn image(
            &self,
            format: vk::Format,
            kind: vk::ImageType,
            tiling: vk::ImageTiling,
            usage: vk::ImageUsageFlags,
            flags: vk::ImageCreateFlags,
        ) -> Result<vk::ImageFormatProperties, vk::Result> {
            let key = ImageKey {
                format,
                kind,
                tiling,
                usage,
                flags,
            };
            let mut cache = self.images.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(result) = cache.get(&key) {
                return *result;
            }
            let result = unsafe {
                self.instance.get_physical_device_image_format_properties(
                    self.physical,
                    format,
                    kind,
                    tiling,
                    usage,
                    flags,
                )
            };
            if result.is_ok() || matches!(result, Err(vk::Result::ERROR_FORMAT_NOT_SUPPORTED)) {
                cache.insert(key, result);
            }
            result
        }
    }
}
