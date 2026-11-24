//! VK_KHR_shader_fma ABI missing from the pinned Ash 1.3.281 bindings.
//! Structure and sType follow Vulkan-Headers' VkPhysicalDeviceShaderFmaFeaturesKHR.
use super::{Adapter, Loaded};
use ash::vk;
use shader::native::FmaFeatures;
use std::ffi::{CStr, c_char, c_void};

pub(super) const NAME: &CStr = c"VK_KHR_shader_fma";

#[repr(C)]
pub(super) struct Features {
    s_type: vk::StructureType,
    p_next: *mut c_void,
    float16: vk::Bool32,
    float32: vk::Bool32,
    float64: vk::Bool32,
}

impl Default for Features {
    fn default() -> Self {
        Self {
            s_type: vk::StructureType::from_raw(1_000_579_000),
            p_next: std::ptr::null_mut(),
            float16: vk::FALSE,
            float32: vk::FALSE,
            float64: vk::FALSE,
        }
    }
}
unsafe impl vk::TaggedStructure for Features {
    const STRUCTURE_TYPE: vk::StructureType = vk::StructureType::from_raw(1_000_579_000);
}
unsafe impl vk::ExtendsPhysicalDeviceFeatures2 for Features {}
unsafe impl vk::ExtendsDeviceCreateInfo for Features {}

pub(super) fn query(loaded: &Loaded, adapter: &Adapter, available: bool, half: bool) -> Features {
    let mut support = Features::default();
    if available {
        unsafe {
            loaded.instance().get_physical_device_features2(
                adapter.physical,
                &mut vk::PhysicalDeviceFeatures2::default().push_next(&mut support),
            );
        }
    }
    // Request a fresh node. F16 retains the existing independent ALU contract;
    // no emitted F64 operation is qualified, even when the device advertises it.
    let enabled = Features {
        float16: (half && support.float16 != 0).into(),
        float32: (support.float32 != 0).into(),
        ..Features::default()
    };
    eprintln!(
        "vk: native exact shader FMA enabled={:?}; rounding and denorm contracts unchanged",
        enabled.state()
    );
    enabled
}

impl Features {
    pub(super) fn state(&self) -> FmaFeatures {
        FmaFeatures {
            float16: self.float16 != 0,
            float32: self.float32 != 0,
        }
    }

    pub(super) fn extensions(&self, names: &mut Vec<*const c_char>) {
        if self.state().bits() != 0 {
            names.push(NAME.as_ptr());
        }
    }

    pub(super) fn enable<'a>(
        &'a mut self,
        features: vk::PhysicalDeviceFeatures2<'a>,
    ) -> vk::PhysicalDeviceFeatures2<'a> {
        if self.state().bits() != 0 {
            features.push_next(self)
        } else {
            features
        }
    }
}
