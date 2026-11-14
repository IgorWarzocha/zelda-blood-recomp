//! Feature requirements from `vk_device.c` when `TOTK_FSR411` is on.
//!
//! The names are the device's, not a guess from the GPU marketing name.

/// Support query results, or an attestation of the same prerequisites enabled
/// on a logical device. Only the latter may be passed to `Upscaler::from_device`.
#[derive(Clone, Debug)]
pub struct Facts {
    pub shader_float16: bool,
    pub shader_int8: bool,
    pub shader_int16: bool,
    pub shader_integer_dot_product: bool,
    pub mixed_float16_acc_f32: bool,
    pub compute_derivative_group_linear: bool,
    pub subgroup_compute: bool,
    pub subgroup_quad: bool,
    pub denorm_preserve_f16: bool,
    pub storage_write_without_format: bool,
    pub synchronization2: bool,
    pub push_descriptor: bool,
    pub mixed_extension: bool,
    pub derivatives_extension: bool,
}

/// The requirement the C runtime logs, in the order it checks them.
pub const REQUIRED: &[&str] = &[
    "VK_VALVE_shader_mixed_float_dot_product",
    "VK_KHR_compute_shader_derivatives",
    "shaderFloat16",
    "shaderInt8",
    "shaderInt16",
    "shaderIntegerDotProduct",
    "shaderMixedFloatDotProductFloat16AccFloat32",
    "computeDerivativeGroupLinear",
    "compute subgroup quad operations",
    "shaderDenormPreserveFloat16",
    "shaderStorageImageWriteWithoutFormat",
    "synchronization2",
    "VK_KHR_push_descriptor",
];

/// The first requirement this device does not meet.
pub fn missing(facts: &Facts) -> Option<&'static str> {
    let checks = [
        (facts.mixed_extension, REQUIRED[0]),
        (facts.derivatives_extension, REQUIRED[1]),
        (facts.shader_float16, REQUIRED[2]),
        (facts.shader_int8, REQUIRED[3]),
        (facts.shader_int16, REQUIRED[4]),
        (facts.shader_integer_dot_product, REQUIRED[5]),
        (facts.mixed_float16_acc_f32, REQUIRED[6]),
        (facts.compute_derivative_group_linear, REQUIRED[7]),
        (facts.subgroup_compute && facts.subgroup_quad, REQUIRED[8]),
        (facts.denorm_preserve_f16, REQUIRED[9]),
        (facts.storage_write_without_format, REQUIRED[10]),
        (facts.synchronization2, REQUIRED[11]),
        (facts.push_descriptor, REQUIRED[12]),
    ];
    checks.into_iter().find(|(ok, _)| !ok).map(|(_, name)| name)
}
