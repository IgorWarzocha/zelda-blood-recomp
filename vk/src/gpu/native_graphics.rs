//! Layout-independent native graphics shader parts on current Vulkan hardware.
use super::game::graphics::{DepthState, RasterState, ShadingRateState};
use super::{adapter::Adapter, descriptor_heap, instance::Loaded};
use crate::Error;
use ash::vk;

pub(super) struct Native {
    pub heap: descriptor_heap::Heap,
    pub diagnostic_gpl: bool,
    pub diagnostic_native_gpl: bool,
    pub diagnostic_sets: bool,
    dynamic: ash::ext::extended_dynamic_state3::Device,
    rates: Option<ash::khr::fragment_shading_rate::Device>,
}
pub(super) fn supported(loaded: &Loaded, adapter: &Adapter) -> bool {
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
impl Native {
    pub(super) fn load(
        loaded: &Loaded,
        adapter: &Adapter,
        device: &ash::Device,
        rates: bool,
    ) -> Result<Self, Error> {
        let (diagnostic_gpl, diagnostic_sets, diagnostic_native_gpl) = match std::env::var(
            "ZELDA_NATIVE_GRAPHICS_DIAGNOSTIC",
        ) {
            Err(std::env::VarError::NotPresent) => (false, false, false),
            Ok(value) if value == "gpl" => (true, false, false),
            Ok(value) if value == "sets" => (false, true, false),
            Ok(value) if value == "native-gpl" => (false, false, true),
            _ => {
                eprintln!(
                    "vk: ZELDA_NATIVE_GRAPHICS_DIAGNOSTIC must be absent, gpl, sets or native-gpl"
                );
                return Err(Error::Unsupported);
            }
        };
        if diagnostic_native_gpl {
            eprintln!(
                "vk: EXPERIMENTAL original Ampere graphics shader-library linking enabled: exact native heap roots, wave32 and multisample state; real movie/scene correctness and frame cost require acceptance"
            );
        } else if diagnostic_gpl {
            eprintln!(
                "vk: DIAGNOSTIC GPL shader-library linking enabled: actual movie rendering is known broken on the current device/driver; not a playability or preparation acceptance mode"
            );
        } else if diagnostic_sets {
            eprintln!(
                "vk: DIAGNOSTIC descriptor-set monolithic graphics enabled: same guest shaders and resources, graphics heap binding bypassed; native compute retains capability-selected binding; not a performance acceptance mode"
            );
        } else {
            eprintln!(
                "vk: GPL correctness fallback active: heap-monolithic graphics, archive source/compute and complete captured native PSO preparation retained; ahead-of-use whole-world graphics libraries unresolved"
            );
        }
        Ok(Self {
            heap: descriptor_heap::Heap::load(loaded.instance(), adapter.physical, device)?,
            diagnostic_gpl,
            diagnostic_native_gpl,
            diagnostic_sets,
            dynamic: ash::ext::extended_dynamic_state3::Device::new(loaded.instance(), device),
            rates: rates
                .then(|| ash::khr::fragment_shading_rate::Device::new(loaded.instance(), device)),
        })
    }
    pub(super) fn raster_states(&self) -> Vec<vk::DynamicState> {
        let mut states = vec![
            vk::DynamicState::VIEWPORT,
            vk::DynamicState::SCISSOR,
            vk::DynamicState::LINE_WIDTH,
            vk::DynamicState::DEPTH_BIAS,
            vk::DynamicState::DEPTH_BIAS_ENABLE,
            vk::DynamicState::CULL_MODE,
            vk::DynamicState::FRONT_FACE,
            vk::DynamicState::RASTERIZER_DISCARD_ENABLE,
            vk::DynamicState::DEPTH_CLAMP_ENABLE_EXT,
            vk::DynamicState::POLYGON_MODE_EXT,
            vk::DynamicState::PROVOKING_VERTEX_MODE_EXT,
            vk::DynamicState::DEPTH_CLIP_NEGATIVE_ONE_TO_ONE_EXT,
        ];
        if self.rates.is_some() {
            states.push(vk::DynamicState::FRAGMENT_SHADING_RATE_KHR);
        }
        states
    }
    pub(super) unsafe fn raster(
        &self,
        device: &ash::Device,
        command: vk::CommandBuffer,
        raster: &RasterState,
        negative_one_to_one: bool,
        rate: &ShadingRateState,
    ) {
        let bias = raster.depth_bias.unwrap_or_default();
        unsafe {
            device.cmd_set_line_width(command, raster.line_width);
            device.cmd_set_depth_bias(command, bias[0], bias[1], bias[2]);
            device.cmd_set_depth_bias_enable(command, raster.depth_bias.is_some());
            device.cmd_set_cull_mode(command, raster.cull);
            device.cmd_set_front_face(command, raster.front);
            device.cmd_set_rasterizer_discard_enable(command, raster.discard);
            self.dynamic
                .cmd_set_depth_clamp_enable(command, raster.depth_clamp);
            self.dynamic.cmd_set_polygon_mode(command, raster.polygon);
            self.dynamic.cmd_set_provoking_vertex_mode(
                command,
                if raster.provoking_vertex_last {
                    vk::ProvokingVertexModeEXT::LAST_VERTEX
                } else {
                    vk::ProvokingVertexModeEXT::FIRST_VERTEX
                },
            );
            self.dynamic
                .cmd_set_depth_clip_negative_one_to_one(command, negative_one_to_one);
            if let Some(rates) = &self.rates {
                (rates.fp().cmd_set_fragment_shading_rate_khr)(
                    command,
                    &vk::Extent2D {
                        width: 1,
                        height: 1,
                    },
                    &[vk::FragmentShadingRateCombinerOpKHR::REPLACE, rate.combiner],
                );
            }
        }
    }

    pub(super) fn fragment_states(&self) -> Vec<vk::DynamicState> {
        let mut states = vec![
            vk::DynamicState::DEPTH_TEST_ENABLE,
            vk::DynamicState::DEPTH_WRITE_ENABLE,
            vk::DynamicState::DEPTH_COMPARE_OP,
            vk::DynamicState::STENCIL_TEST_ENABLE,
            vk::DynamicState::STENCIL_OP,
            vk::DynamicState::STENCIL_COMPARE_MASK,
            vk::DynamicState::STENCIL_WRITE_MASK,
            vk::DynamicState::STENCIL_REFERENCE,
            vk::DynamicState::SAMPLE_MASK_EXT,
            vk::DynamicState::ALPHA_TO_COVERAGE_ENABLE_EXT,
        ];
        if self.rates.is_some() {
            states.push(vk::DynamicState::FRAGMENT_SHADING_RATE_KHR);
        }
        states
    }

    pub(super) unsafe fn fragment(
        &self,
        device: &ash::Device,
        command: vk::CommandBuffer,
        depth: &DepthState,
        sample_mask: u32,
        alpha_to_coverage: bool,
        samples: vk::SampleCountFlags,
    ) {
        unsafe {
            device.cmd_set_depth_test_enable(command, depth.test);
            device.cmd_set_depth_write_enable(command, depth.write);
            device.cmd_set_depth_compare_op(command, depth.compare);
            device.cmd_set_stencil_test_enable(command, depth.stencil);
            for (face, s) in [
                (vk::StencilFaceFlags::FRONT, depth.front),
                (vk::StencilFaceFlags::BACK, depth.back),
            ] {
                device.cmd_set_stencil_op(
                    command,
                    face,
                    s.fail_op,
                    s.pass_op,
                    s.depth_fail_op,
                    s.compare_op,
                );
                device.cmd_set_stencil_compare_mask(command, face, s.compare_mask);
                device.cmd_set_stencil_write_mask(command, face, s.write_mask);
                device.cmd_set_stencil_reference(command, face, s.reference);
            }
            let masks = [sample_mask; 2];
            self.dynamic.cmd_set_sample_mask(
                command,
                samples,
                &masks[..samples.as_raw().div_ceil(32) as usize],
            );
            self.dynamic
                .cmd_set_alpha_to_coverage_enable(command, alpha_to_coverage);
        }
    }
}
