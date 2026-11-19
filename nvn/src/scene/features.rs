//! Derive FSR qualification from the adapter's single Vulkan feature/property
//! query. Do not query again or make a second logical-device chain.
use ash::vk;
use native_vk::scene::{
    FsrFacts,
    features::{EXTENSIONS, MixedFeatures, Requirements},
    missing,
};
use std::ffi::CStr;

type Derivatives = vk::PhysicalDeviceComputeShaderDerivativesFeaturesNV<'static>;

pub(crate) struct Query {
    pub(crate) mixed: MixedFeatures,
    pub(crate) derivatives: Derivatives,
    pub(crate) supported: [bool; 3],
}

impl Query {
    pub(crate) fn new(has: impl Fn(&CStr) -> bool) -> Self {
        Self {
            mixed: MixedFeatures::default(),
            derivatives: Derivatives::default(),
            supported: EXTENSIONS.map(has),
        }
    }

    pub(crate) fn enabled(
        &self,
        core: &vk::PhysicalDeviceFeatures,
        f12: &vk::PhysicalDeviceVulkan12Features<'_>,
        f13: &vk::PhysicalDeviceVulkan13Features<'_>,
        p11: &vk::PhysicalDeviceVulkan11Properties<'_>,
        p12: &vk::PhysicalDeviceVulkan12Properties<'_>,
    ) -> Option<Requirements> {
        if core.shader_storage_image_extended_formats == 0 {
            return None;
        }
        let [push_descriptor, derivatives_extension, mixed_extension] = self.supported;
        let facts = FsrFacts {
            shader_float16: f12.shader_float16 != 0,
            shader_int8: f12.shader_int8 != 0,
            shader_int16: core.shader_int16 != 0,
            shader_integer_dot_product: f13.shader_integer_dot_product != 0,
            mixed_float16_acc_f32: self.mixed.float16_acc_f32 != 0,
            compute_derivative_group_linear: self.derivatives.compute_derivative_group_linear != 0,
            subgroup_compute: p11
                .subgroup_supported_stages
                .contains(vk::ShaderStageFlags::COMPUTE),
            subgroup_quad: p11
                .subgroup_supported_operations
                .contains(vk::SubgroupFeatureFlags::QUAD),
            denorm_preserve_f16: p12.shader_denorm_preserve_float16 != 0,
            storage_write_without_format: core.shader_storage_image_write_without_format != 0,
            synchronization2: f13.synchronization2 != 0,
            push_descriptor,
            mixed_extension,
            derivatives_extension,
        };
        if missing(&facts).is_some() {
            return None;
        }
        // Discard pNext links owned by the physical query.
        let mut mixed = MixedFeatures::default();
        mixed.float16_acc_f32 = vk::TRUE;
        let derivatives = Derivatives::default().compute_derivative_group_linear(true);
        Some(Requirements {
            facts,
            mixed,
            derivatives,
        })
    }
}
