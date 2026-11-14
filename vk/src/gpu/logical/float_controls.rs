//! The ordinary F16 ALU contract is independent of matrix tiles and subgroups.
use super::{Adapter, Loaded};
use ash::vk;

pub(super) fn preserved_float16(loaded: &Loaded, adapter: &Adapter, shader_float16: bool) -> bool {
    let mut floats = vk::PhysicalDeviceVulkan12Properties::default();
    unsafe {
        loaded.instance().get_physical_device_properties2(
            adapter.physical,
            &mut vk::PhysicalDeviceProperties2::default().push_next(&mut floats),
        );
    }
    // policy::v12 enables shaderFloat16 whenever this supported feature is set.
    // Only 16-bit execution modes are emitted; F32 FTZ remains instruction-local.
    // NONE couples the modes to F32 too, whose controls this lowering does not
    // change. 32_BIT_ONLY separates F32; this emitter does not produce F64.
    let enabled = shader_float16
        && floats.shader_denorm_preserve_float16 != 0
        && floats.shader_rounding_mode_rte_float16 != 0
        && floats.denorm_behavior_independence != vk::ShaderFloatControlsIndependence::NONE
        && floats.rounding_mode_independence != vk::ShaderFloatControlsIndependence::NONE;
    eprintln!(
        "vk: native packed F16 enabled={enabled} shader_float16={shader_float16} denorm_preserve16={} rte16={} denorm_independence={:?} rounding_independence={:?}; all supported shader stages, independent of cooperative-matrix/subgroup support",
        floats.shader_denorm_preserve_float16 != 0,
        floats.shader_rounding_mode_rte_float16 != 0,
        floats.denorm_behavior_independence,
        floats.rounding_mode_independence,
    );
    enabled
}
