//! Logical-device feature requests and sampler policy.
use crate::Error;
use ash::vk;

pub(super) fn heap_routes(
    loaded: &super::Loaded,
    adapter: &super::Adapter,
    has: &impl Fn(&std::ffi::CStr) -> bool,
    heap: bool,
    maintenance5: bool,
    capture: bool,
) -> (bool, Option<super::generated_commands::Configuration>) {
    let dynamic_output = heap
        && has(ash::ext::extended_dynamic_state2::NAME)
        && super::super::native_graphics::output_supported(loaded, adapter);
    let generated = (heap && maintenance5 && !capture && has(super::generated_commands::NAME))
        .then(|| super::generated_commands::Configuration::query(loaded, adapter))
        .flatten();
    eprintln!(
        "vk: layout-independent descriptor heap={heap}; unsupported devices retain descriptor-set monolithic pipelines"
    );
    eprintln!(
        "vk: ordered generated native draw stream={}; unsupported segments use ordered direct draws",
        generated.is_some()
    );
    (dynamic_output, generated)
}

pub(super) fn uint8_indices(enabled: bool) -> bool {
    if enabled {
        eprintln!("vk: native uint8 indices enabled (restart index 0xff)");
    } else {
        eprintln!("vk: native uint8 indices unavailable; NVN uses CPU uint16 widening");
    }
    enabled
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
    cooperative_matrix: bool,
) -> vk::PhysicalDeviceVulkan12Features<'static> {
    vk::PhysicalDeviceVulkan12Features::default()
        .host_query_reset(supported12.host_query_reset != 0)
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
    supported: &vk::PhysicalDeviceFeatures,
    max_anisotropy: f32,
) -> Result<(bool, f32), Error> {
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
        (requested_anisotropy as f32).min(max_anisotropy)
    } else {
        0.0
    };
    eprintln!(
        "vk: sampler anisotropy floor={sampler_anisotropy_floor}x requested={requested_anisotropy}x enabled_device_feature={sampler_anisotropy}; normalized linear minification with a mip range only; higher guest requests preserved, TOTK_ANISO=0 opts out"
    );
    Ok((sampler_anisotropy, sampler_anisotropy_floor))
}
