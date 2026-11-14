//! The ordinary F16 ALU contract is independent of matrix tiles and subgroups.
use super::{Adapter, Loaded};
use ash::vk;

pub(super) struct Contracts {
    pub preserved_float16: bool,
    /// shaderDenormFlushToZeroFloat32 with denorm independence of 32-bit or all
    /// widths. `.FTZ` `.DNZ` multiplies may then declare DenormFlushToZero 32.
    pub denorm_flush_32: bool,
}

pub(super) fn contracts(loaded: &Loaded, adapter: &Adapter, shader_float16: bool) -> Contracts {
    let mut floats = vk::PhysicalDeviceVulkan12Properties::default();
    unsafe {
        loaded.instance().get_physical_device_properties2(
            adapter.physical,
            &mut vk::PhysicalDeviceProperties2::default().push_next(&mut floats),
        );
    }
    // policy::v12 enables shaderFloat16 whenever this supported feature is set.
    // Packed F16 emits only 16-bit execution modes. NONE couples those modes to
    // F32. 32_BIT_ONLY separates F32; this emitter does not produce F64.
    let preserved_float16 = shader_float16
        && floats.shader_denorm_preserve_float16 != 0
        && floats.shader_rounding_mode_rte_float16 != 0
        && floats.denorm_behavior_independence != vk::ShaderFloatControlsIndependence::NONE
        && floats.rounding_mode_independence != vk::ShaderFloatControlsIndependence::NONE;
    let denorm_flush_32 = floats.shader_denorm_flush_to_zero_float32 != 0
        && matches!(
            floats.denorm_behavior_independence,
            vk::ShaderFloatControlsIndependence::TYPE_32_ONLY
                | vk::ShaderFloatControlsIndependence::ALL
        );
    eprintln!(
        "vk: native packed F16 enabled={preserved_float16} denorm_flush_32={denorm_flush_32} shader_float16={shader_float16} denorm_preserve16={} rte16={} denorm_flush32={} denorm_independence={:?} rounding_independence={:?}; packed F16 is independent of cooperative-matrix/subgroup support",
        floats.shader_denorm_preserve_float16 != 0,
        floats.shader_rounding_mode_rte_float16 != 0,
        floats.shader_denorm_flush_to_zero_float32 != 0,
        floats.denorm_behavior_independence,
        floats.rounding_mode_independence,
    );
    Contracts {
        preserved_float16,
        denorm_flush_32,
    }
}
