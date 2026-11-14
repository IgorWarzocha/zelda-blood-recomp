//! Queried FSR prerequisites and typed device-create feature requests.
use crate::{Error, Facts, missing};
use ash::vk;

pub const EXTENSIONS: [&std::ffi::CStr; 3] = [
    c"VK_KHR_push_descriptor",
    c"VK_KHR_compute_shader_derivatives",
    c"VK_VALVE_shader_mixed_float_dot_product",
];

/// VALVE feature ABI missing from ash 0.38; matches vulkan_core.h.
#[repr(C)]
pub struct MixedFeatures {
    s_type: vk::StructureType,
    p_next: *mut std::ffi::c_void,
    pub float16_acc_f32: vk::Bool32,
    float16_acc_f16: vk::Bool32,
    bf16: vk::Bool32,
    f8: vk::Bool32,
}

impl Default for MixedFeatures {
    fn default() -> Self {
        Self {
            s_type: Self::STRUCTURE_TYPE,
            p_next: std::ptr::null_mut(),
            float16_acc_f32: 0,
            float16_acc_f16: 0,
            bf16: 0,
            f8: 0,
        }
    }
}
use ash::vk::TaggedStructure;
unsafe impl TaggedStructure for MixedFeatures {
    const STRUCTURE_TYPE: vk::StructureType = vk::StructureType::from_raw(1_000_673_000);
}
unsafe impl vk::ExtendsPhysicalDeviceFeatures2 for MixedFeatures {}
unsafe impl vk::ExtendsDeviceCreateInfo for MixedFeatures {}

pub struct Requirements {
    pub facts: Facts,
    pub mixed: MixedFeatures,
    /// KHR and NV use the same feature structure and structure type.
    pub derivatives: vk::PhysicalDeviceComputeShaderDerivativesFeaturesNV<'static>,
}

impl Requirements {
    /// Query support only. These facts do not attest logical-device enablement.
    ///
    /// # Safety
    /// `physical` must belong to `instance`, supporting Vulkan 1.3.
    pub unsafe fn query(
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
    ) -> Result<Self, Error> {
        let properties = unsafe { instance.get_physical_device_properties(physical) };
        if properties.api_version < vk::API_VERSION_1_3 {
            return Err(Error::Requirement("Vulkan 1.3"));
        }
        let extensions = unsafe { instance.enumerate_device_extension_properties(physical) }
            .map_err(|err| Error::Vulkan("vkEnumerateDeviceExtensionProperties", err.as_raw()))?;
        let has = |name: &std::ffi::CStr| {
            extensions
                .iter()
                .any(|ext| unsafe { std::ffi::CStr::from_ptr(ext.extension_name.as_ptr()) == name })
        };
        let mut mixed = MixedFeatures::default();
        let mut derivatives = vk::PhysicalDeviceComputeShaderDerivativesFeaturesNV::default();
        let mut f12 = vk::PhysicalDeviceVulkan12Features::default();
        let mut f13 = vk::PhysicalDeviceVulkan13Features::default();
        let mut features = vk::PhysicalDeviceFeatures2::default()
            .push_next(&mut f12)
            .push_next(&mut f13);
        if has(EXTENSIONS[2]) {
            features = features.push_next(&mut mixed);
        }
        if has(EXTENSIONS[1]) {
            features = features.push_next(&mut derivatives);
        }
        unsafe { instance.get_physical_device_features2(physical, &mut features) };
        let core = features.features;
        let mut floats = vk::PhysicalDeviceFloatControlsProperties::default();
        let mut subgroup = vk::PhysicalDeviceSubgroupProperties::default();
        let mut properties = vk::PhysicalDeviceProperties2::default()
            .push_next(&mut floats)
            .push_next(&mut subgroup);
        unsafe { instance.get_physical_device_properties2(physical, &mut properties) };
        let facts = Facts {
            shader_float16: f12.shader_float16 != 0,
            shader_int8: f12.shader_int8 != 0,
            shader_int16: core.shader_int16 != 0,
            shader_integer_dot_product: f13.shader_integer_dot_product != 0,
            mixed_float16_acc_f32: mixed.float16_acc_f32 != 0,
            compute_derivative_group_linear: derivatives.compute_derivative_group_linear != 0,
            subgroup_compute: subgroup
                .supported_stages
                .contains(vk::ShaderStageFlags::COMPUTE),
            subgroup_quad: subgroup
                .supported_operations
                .contains(vk::SubgroupFeatureFlags::QUAD),
            denorm_preserve_f16: floats.shader_denorm_preserve_float16 != 0,
            storage_write_without_format: core.shader_storage_image_write_without_format != 0,
            synchronization2: f13.synchronization2 != 0,
            push_descriptor: has(EXTENSIONS[0]),
            mixed_extension: has(EXTENSIONS[2]),
            derivatives_extension: has(EXTENSIONS[1]),
        };
        // Return clean requests, never links into the temporary query chain.
        mixed = MixedFeatures::default();
        mixed.float16_acc_f32 = facts.mixed_float16_acc_f32.into();
        derivatives = vk::PhysicalDeviceComputeShaderDerivativesFeaturesNV::default()
            .compute_derivative_group_linear(facts.compute_derivative_group_linear);
        Ok(Self {
            facts,
            mixed,
            derivatives,
        })
    }

    /// Merge prerequisites into the caller's single core/1.2/1.3 chain.
    /// Also attach `mixed`, `derivatives` and enable all `EXTENSIONS` at creation.
    pub fn enable(
        &self,
        core: &mut vk::PhysicalDeviceFeatures,
        f12: &mut vk::PhysicalDeviceVulkan12Features<'_>,
        f13: &mut vk::PhysicalDeviceVulkan13Features<'_>,
    ) -> Result<(), Error> {
        if let Some(name) = missing(&self.facts) {
            return Err(Error::Requirement(name));
        }
        core.shader_int16 = vk::TRUE;
        core.shader_storage_image_write_without_format = vk::TRUE;
        f12.shader_float16 = vk::TRUE;
        f12.shader_int8 = vk::TRUE;
        f13.shader_integer_dot_product = vk::TRUE;
        f13.synchronization2 = vk::TRUE;
        Ok(())
    }
}
