//! The official SDK chooses its model. Request actual Vulkan features, not
//! the old captured INT8 provider's hardcoded prerequisite list.
use crate::Error;
use ash::vk;
use std::ffi::{CStr, c_void};

/// Missing Ash 0.38 bindings for VK_EXT_shader_float8.
#[repr(C)]
pub struct Float8 {
    s_type: vk::StructureType,
    p_next: *mut c_void,
    pub shader_float8: vk::Bool32,
    pub cooperative_matrix: vk::Bool32,
}

impl Default for Float8 {
    fn default() -> Self {
        Self {
            s_type: Self::STRUCTURE_TYPE,
            p_next: std::ptr::null_mut(),
            shader_float8: 0,
            cooperative_matrix: 0,
        }
    }
}

unsafe impl TaggedStructure for Float8 {
    const STRUCTURE_TYPE: vk::StructureType = vk::StructureType::from_raw(1000567000);
}
unsafe impl vk::ExtendsPhysicalDeviceFeatures2 for Float8 {}
unsafe impl vk::ExtendsDeviceCreateInfo for Float8 {}

/// Missing Ash 0.38 bindings for VK_NV_cooperative_matrix2.
#[repr(C)]
pub struct CooperativeMatrix2 {
    s_type: vk::StructureType,
    p_next: *mut c_void,
    workgroup_scope: vk::Bool32,
    flexible_dimensions: vk::Bool32,
    reductions: vk::Bool32,
    pub conversions: vk::Bool32,
    per_element_operations: vk::Bool32,
    tensor_addressing: vk::Bool32,
    block_loads: vk::Bool32,
}

impl Default for CooperativeMatrix2 {
    fn default() -> Self {
        Self {
            s_type: Self::STRUCTURE_TYPE,
            p_next: std::ptr::null_mut(),
            workgroup_scope: 0,
            flexible_dimensions: 0,
            reductions: 0,
            conversions: 0,
            per_element_operations: 0,
            tensor_addressing: 0,
            block_loads: 0,
        }
    }
}

unsafe impl TaggedStructure for CooperativeMatrix2 {
    const STRUCTURE_TYPE: vk::StructureType = vk::StructureType::from_raw(1000593000);
}
unsafe impl vk::ExtendsPhysicalDeviceFeatures2 for CooperativeMatrix2 {}
unsafe impl vk::ExtendsDeviceCreateInfo for CooperativeMatrix2 {}

const _: () = assert!(std::mem::size_of::<Float8>() == 24);
const _: () = assert!(std::mem::size_of::<CooperativeMatrix2>() == 48);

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

#[derive(Clone, Debug)]
pub struct Facts {
    pub fp8: bool,
    missing: Option<&'static str>,
}
pub fn missing(facts: &Facts) -> Option<&'static str> {
    facts.missing
}

pub struct Requirements {
    pub facts: Facts,
    mixed: MixedFeatures,
    derivatives: vk::PhysicalDeviceComputeShaderDerivativesFeaturesNV<'static>,
    coherent: vk::PhysicalDeviceCoherentMemoryFeaturesAMD<'static>,
    float8: Float8,
    matrix2: CooperativeMatrix2,
    pub extensions: Vec<&'static CStr>,
    variable_pointers: vk::Bool32,
    variable_pointers_storage: vk::Bool32,
    storage16: vk::Bool32,
    int8: vk::Bool32,
    integer_dot: vk::Bool32,
}
impl Requirements {
    /// # Safety
    /// physical belongs to this instance.
    pub unsafe fn query(
        instance: &ash::Instance,
        physical: vk::PhysicalDevice,
    ) -> Result<Self, Error> {
        let props = unsafe { instance.get_physical_device_properties(physical) };
        let available = unsafe { instance.enumerate_device_extension_properties(physical) }
            .map_err(|e| Error::Vulkan("vkEnumerateDeviceExtensionProperties", e.as_raw()))?;
        let has = |name: &CStr| {
            available
                .iter()
                .any(|e| unsafe { CStr::from_ptr(e.extension_name.as_ptr()) == name })
        };
        let push = c"VK_KHR_push_descriptor";
        let mixed_name = c"VK_VALVE_shader_mixed_float_dot_product";
        let derivatives_name = c"VK_KHR_compute_shader_derivatives";
        let coherent_name = c"VK_AMD_device_coherent_memory";
        let matrix_name = c"VK_KHR_cooperative_matrix";
        let float8_name = c"VK_EXT_shader_float8";
        let matrix2_name = c"VK_NV_cooperative_matrix2";
        let fp8_ext = has(matrix_name) && has(float8_name) && has(matrix2_name);
        let mut f11 = vk::PhysicalDeviceVulkan11Features::default();
        let mut f12 = vk::PhysicalDeviceVulkan12Features::default();
        let mut f13 = vk::PhysicalDeviceVulkan13Features::default();
        let mut mixed = MixedFeatures::default();
        let mut derivatives = vk::PhysicalDeviceComputeShaderDerivativesFeaturesNV::default();
        let mut coherent = vk::PhysicalDeviceCoherentMemoryFeaturesAMD::default();
        let mut matrix = vk::PhysicalDeviceCooperativeMatrixFeaturesKHR::default();
        let mut float8 = Float8::default();
        let mut matrix2 = CooperativeMatrix2::default();
        let mut query = vk::PhysicalDeviceFeatures2::default()
            .push_next(&mut f11)
            .push_next(&mut f12)
            .push_next(&mut f13);
        if has(mixed_name) {
            query = query.push_next(&mut mixed);
        }
        if has(derivatives_name) {
            query = query.push_next(&mut derivatives);
        }
        if has(coherent_name) {
            query = query.push_next(&mut coherent);
        }
        if fp8_ext {
            query = query
                .push_next(&mut matrix)
                .push_next(&mut float8)
                .push_next(&mut matrix2);
        }
        unsafe {
            instance.get_physical_device_features2(physical, &mut query);
        }
        let core = query.features;
        let fp8 = fp8_ext
            && matrix.cooperative_matrix != 0
            && float8.shader_float8 != 0
            && float8.cooperative_matrix != 0
            && matrix2.conversions != 0
            && f11.storage_buffer16_bit_access != 0
            && f11.variable_pointers != 0
            && f12.vulkan_memory_model != 0;
        let int8 = has(mixed_name)
            && mixed.float16_acc_f32 != 0
            && f12.shader_int8 != 0
            && f13.shader_integer_dot_product != 0;
        let missing = if props.vendor_id != 0x1002 {
            Some("AMD Radeon")
        } else if props.api_version < vk::API_VERSION_1_3 {
            Some("Vulkan 1.3")
        } else if !has(push) {
            Some("VK_KHR_push_descriptor (game camera)")
        } else if !has(derivatives_name) || derivatives.compute_derivative_group_linear == 0 {
            Some("compute shader derivatives")
        } else if f12.shader_float16 == 0
            || core.shader_int16 == 0
            || core.shader_storage_image_write_without_format == 0
        {
            Some("FP16 / storage image support")
        } else if f13.synchronization2 == 0 || f13.subgroup_size_control == 0 {
            Some("synchronization2 / subgroup size control")
        } else if props.device_id == 0x7550 && !fp8_ext {
            Some(
                "RDNA4 FP8 cooperative matrix extensions (VK_KHR_cooperative_matrix, VK_EXT_shader_float8, VK_NV_cooperative_matrix2)",
            )
        } else if props.device_id == 0x7550 && !fp8 {
            Some("RDNA4 FP8 cooperative matrix feature bits")
        } else if !fp8 && !int8 {
            Some("FSR 4 ML features")
        } else {
            None
        };
        let mut extensions = vec![push, derivatives_name];
        let mixed_enabled = has(mixed_name) && mixed.float16_acc_f32 != 0;
        let coherent_enabled = has(coherent_name) && coherent.device_coherent_memory != 0;
        if mixed_enabled {
            extensions.push(mixed_name);
        }
        if coherent_enabled {
            extensions.push(coherent_name);
        }
        if fp8 {
            extensions.extend([float8_name, matrix2_name]);
        }
        let mut clean_mixed = MixedFeatures::default();
        clean_mixed.float16_acc_f32 = mixed_enabled.into();
        let clean_derivatives = vk::PhysicalDeviceComputeShaderDerivativesFeaturesNV::default()
            .compute_derivative_group_linear(derivatives.compute_derivative_group_linear != 0)
            .compute_derivative_group_quads(derivatives.compute_derivative_group_quads != 0);
        let mut clean_float8 = Float8::default();
        clean_float8.shader_float8 = fp8.into();
        clean_float8.cooperative_matrix = fp8.into();
        let mut clean_matrix2 = CooperativeMatrix2::default();
        clean_matrix2.conversions = fp8.into();
        Ok(Self {
            facts: Facts { fp8, missing },
            mixed: clean_mixed,
            derivatives: clean_derivatives,
            coherent: vk::PhysicalDeviceCoherentMemoryFeaturesAMD::default()
                .device_coherent_memory(coherent_enabled),
            float8: clean_float8,
            matrix2: clean_matrix2,
            extensions,
            variable_pointers: f11.variable_pointers,
            variable_pointers_storage: f11.variable_pointers_storage_buffer,
            storage16: f11.storage_buffer16_bit_access,
            int8: f12.shader_int8,
            integer_dot: f13.shader_integer_dot_product,
        })
    }

    pub fn enable(
        &self,
        core: &mut vk::PhysicalDeviceFeatures,
        f11: &mut vk::PhysicalDeviceVulkan11Features<'_>,
        f12: &mut vk::PhysicalDeviceVulkan12Features<'_>,
        f13: &mut vk::PhysicalDeviceVulkan13Features<'_>,
    ) -> Result<(), Error> {
        if let Some(name) = missing(&self.facts) {
            return Err(Error::Requirement(name));
        }
        core.shader_int16 = vk::TRUE;
        core.shader_storage_image_write_without_format = vk::TRUE;
        f11.storage_buffer16_bit_access = self.storage16;
        f11.variable_pointers = self.variable_pointers;
        f11.variable_pointers_storage_buffer = self.variable_pointers_storage;
        f12.shader_float16 = vk::TRUE;
        f12.shader_int8 = self.int8;
        if self.facts.fp8 {
            f12.vulkan_memory_model = vk::TRUE;
        }
        f13.shader_integer_dot_product = self.integer_dot;
        f13.synchronization2 = vk::TRUE;
        f13.subgroup_size_control = vk::TRUE;
        Ok(())
    }

    /// Add only SDK-specific structures. The caller owns the shared core and
    /// KHR cooperative-matrix structs, which may have other consumers.
    pub fn chain<'a>(
        &'a mut self,
        mut chain: vk::PhysicalDeviceFeatures2<'a>,
    ) -> vk::PhysicalDeviceFeatures2<'a> {
        chain = chain.push_next(&mut self.derivatives);
        if self.mixed.float16_acc_f32 != 0 {
            chain = chain.push_next(&mut self.mixed);
        }
        if self.coherent.device_coherent_memory != 0 {
            chain = chain.push_next(&mut self.coherent);
        }
        if self.facts.fp8 {
            chain = chain
                .push_next(&mut self.float8)
                .push_next(&mut self.matrix2);
        }
        chain
    }
}
