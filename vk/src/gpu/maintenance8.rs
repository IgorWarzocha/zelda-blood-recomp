//! VK_KHR_maintenance8 feature ABI absent from the pinned Ash bindings.
use ash::vk;
use std::ffi::c_void;

pub const NAME: &std::ffi::CStr = c"VK_KHR_maintenance8";

#[repr(C)]
pub struct Features {
    s_type: vk::StructureType,
    p_next: *mut c_void,
    pub enabled: vk::Bool32,
}

impl Default for Features {
    fn default() -> Self {
        Self {
            s_type: vk::StructureType::from_raw(1_000_574_000),
            p_next: std::ptr::null_mut(),
            enabled: vk::FALSE,
        }
    }
}
unsafe impl vk::TaggedStructure for Features {
    const STRUCTURE_TYPE: vk::StructureType = vk::StructureType::from_raw(1_000_574_000);
}
unsafe impl vk::ExtendsPhysicalDeviceFeatures2 for Features {}
unsafe impl vk::ExtendsDeviceCreateInfo for Features {}

/// Query one physical device enumerated by this Vulkan instance.
///
/// # Safety
/// `physical` must be a live physical device belonging to `instance`.
pub unsafe fn query(
    instance: &ash::Instance,
    physical: vk::PhysicalDevice,
    available: bool,
) -> Features {
    let mut features = Features::default();
    if available {
        unsafe {
            instance.get_physical_device_features2(
                physical,
                &mut vk::PhysicalDeviceFeatures2::default().push_next(&mut features),
            );
        }
    }
    features.p_next = std::ptr::null_mut();
    eprintln!(
        "vk: maintenance8 dynamic texture offsets enabled={}",
        features.enabled != 0
    );
    features
}
