//! The VK_KHR_pipeline_binary ABI needed for the driver's global cache key.
//! The pinned Ash predates this extension.
use ash::vk;
use std::ffi::{CStr, c_void};

pub(super) const NAME: &CStr = c"VK_KHR_pipeline_binary";

#[repr(C)]
pub(super) struct Features {
    s_type: vk::StructureType,
    p_next: *mut c_void,
    enabled: vk::Bool32,
}

unsafe impl vk::TaggedStructure for Features {
    const STRUCTURE_TYPE: vk::StructureType = vk::StructureType::from_raw(1_000_483_000);
}
unsafe impl vk::ExtendsPhysicalDeviceFeatures2 for Features {}
unsafe impl vk::ExtendsDeviceCreateInfo for Features {}

pub(super) fn enable(
    loaded: &super::Loaded,
    adapter: &super::Adapter,
    available: bool,
) -> Option<Features> {
    use vk::TaggedStructure;
    if !available {
        return None;
    }
    let mut feature = Features {
        s_type: Features::STRUCTURE_TYPE,
        p_next: std::ptr::null_mut(),
        enabled: vk::FALSE,
    };
    unsafe {
        loaded.instance().get_physical_device_features2(
            adapter.physical,
            &mut vk::PhysicalDeviceFeatures2::default().push_next(&mut feature),
        );
    }
    feature.p_next = std::ptr::null_mut();
    (feature.enabled != vk::FALSE).then_some(feature)
}

pub(super) fn global(loaded: &super::Loaded, device: &ash::Device) -> Option<(u32, [u8; 32])> {
    #[repr(C)]
    struct Key {
        s_type: vk::StructureType,
        p_next: *mut c_void,
        size: u32,
        data: [u8; 32],
    }
    type GetKey = unsafe extern "system" fn(vk::Device, *const c_void, *mut Key) -> vk::Result;
    let proc = unsafe {
        loaded
            .instance()
            .get_device_proc_addr(device.handle(), c"vkGetPipelineKeyKHR".as_ptr())
    }?;
    let get: GetKey = unsafe { std::mem::transmute(proc) };
    let mut key = Key {
        s_type: vk::StructureType::from_raw(1_000_483_003),
        p_next: std::ptr::null_mut(),
        size: 0,
        data: [0; 32],
    };
    // Null create info asks the implementation for the logical device's
    // global compatibility key (RADV includes its effective option hash).
    let status = unsafe { get(device.handle(), std::ptr::null(), &mut key) };
    (status == vk::Result::SUCCESS && (1..=32).contains(&key.size)).then_some((key.size, key.data))
}
