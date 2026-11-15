//! Query and enable exact native dynamic-state bundles independently.
use super::*;

pub(in crate::gpu) fn supported(loaded: &Loaded, adapter: &Adapter) -> bool {
    let mut heap = descriptor_heap::Features::default();
    let mut gpl = vk::PhysicalDeviceGraphicsPipelineLibraryFeaturesEXT::default();
    let mut dynamic = vk::PhysicalDeviceExtendedDynamicState3FeaturesEXT::default();
    let mut maintenance = vk::PhysicalDeviceMaintenance5FeaturesKHR::default();
    let mut query = vk::PhysicalDeviceFeatures2::default()
        .push_next(&mut heap)
        .push_next(&mut gpl)
        .push_next(&mut dynamic)
        .push_next(&mut maintenance);
    unsafe {
        loaded
            .instance()
            .get_physical_device_features2(adapter.physical, &mut query);
    }
    let mut properties = vk::PhysicalDeviceGraphicsPipelineLibraryPropertiesEXT::default();
    let mut heap_properties = descriptor_heap::Properties::default();
    unsafe {
        loaded.instance().get_physical_device_properties2(
            adapter.physical,
            &mut vk::PhysicalDeviceProperties2::default()
                .push_next(&mut properties)
                .push_next(&mut heap_properties),
        );
    }
    heap.descriptor_heap != 0
        && gpl.graphics_pipeline_library != 0
        && maintenance.maintenance5 != 0
        && properties.graphics_pipeline_library_fast_linking != 0
        && properties.graphics_pipeline_library_independent_interpolation_decoration != 0
        && dynamic.extended_dynamic_state3_depth_clamp_enable != 0
        && dynamic.extended_dynamic_state3_polygon_mode != 0
        && dynamic.extended_dynamic_state3_provoking_vertex_mode != 0
        && dynamic.extended_dynamic_state3_depth_clip_negative_one_to_one != 0
        && dynamic.extended_dynamic_state3_sample_mask != 0
        && dynamic.extended_dynamic_state3_alpha_to_coverage_enable != 0
        && heap_properties.max_push_data >= 32
        && [
            heap_properties.sampler_alignment,
            heap_properties.resource_alignment,
            heap_properties.sampler_descriptor_alignment,
            heap_properties.image_descriptor_alignment,
            heap_properties.buffer_descriptor_alignment,
        ]
        .into_iter()
        .all(|v| v.is_power_of_two() && v <= 8)
}

pub(in crate::gpu) fn output_supported(loaded: &Loaded, adapter: &Adapter) -> bool {
    let mut dynamic2 = vk::PhysicalDeviceExtendedDynamicState2FeaturesEXT::default();
    let mut dynamic3 = vk::PhysicalDeviceExtendedDynamicState3FeaturesEXT::default();
    unsafe {
        loaded.instance().get_physical_device_features2(
            adapter.physical,
            &mut vk::PhysicalDeviceFeatures2::default()
                .push_next(&mut dynamic2)
                .push_next(&mut dynamic3),
        );
    }
    dynamic2.extended_dynamic_state2_logic_op != 0
        && dynamic3.extended_dynamic_state3_logic_op_enable != 0
        && dynamic3.extended_dynamic_state3_color_blend_enable != 0
        && dynamic3.extended_dynamic_state3_color_blend_equation != 0
        && dynamic3.extended_dynamic_state3_color_write_mask != 0
}

pub(in crate::gpu) fn dynamic3(
    native: bool,
    output: bool,
) -> vk::PhysicalDeviceExtendedDynamicState3FeaturesEXT<'static> {
    vk::PhysicalDeviceExtendedDynamicState3FeaturesEXT::default()
        .extended_dynamic_state3_depth_clamp_enable(native)
        .extended_dynamic_state3_sample_mask(native)
        .extended_dynamic_state3_alpha_to_coverage_enable(native)
        .extended_dynamic_state3_polygon_mode(native)
        .extended_dynamic_state3_provoking_vertex_mode(native)
        .extended_dynamic_state3_depth_clip_negative_one_to_one(native)
        .extended_dynamic_state3_logic_op_enable(output)
        .extended_dynamic_state3_color_blend_enable(output)
        .extended_dynamic_state3_color_blend_equation(output)
        .extended_dynamic_state3_color_write_mask(output)
}
