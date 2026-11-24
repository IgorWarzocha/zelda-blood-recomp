//! Maintenance10 ABI from the Vulkan registry, newer than the pinned Ash.
use super::{Adapter, Loaded, Logical};
use ash::vk;
use std::{
    ffi::{CStr, c_void},
    ptr,
};

pub(super) const NAME: &CStr = c"VK_KHR_maintenance10";
const DEPTH_COPY_ON_COMPUTE: u64 = 1 << 52;
const STENCIL_COPY_ON_COMPUTE: u64 = 1 << 54;

#[repr(C)]
pub(super) struct Features {
    s_type: vk::StructureType,
    p_next: *mut c_void,
    enabled: vk::Bool32,
}

unsafe impl vk::TaggedStructure for Features {
    const STRUCTURE_TYPE: vk::StructureType = vk::StructureType::from_raw(1_000_630_000);
}
unsafe impl vk::ExtendsPhysicalDeviceFeatures2 for Features {}
unsafe impl vk::ExtendsDeviceCreateInfo for Features {}

impl Features {
    pub(super) fn query(loaded: &Loaded, adapter: &Adapter, available: bool) -> Self {
        use vk::TaggedStructure;
        let mut out = Self {
            s_type: Self::STRUCTURE_TYPE,
            p_next: ptr::null_mut(),
            enabled: vk::FALSE,
        };
        if available {
            unsafe {
                loaded.instance().get_physical_device_features2(
                    adapter.physical,
                    &mut vk::PhysicalDeviceFeatures2::default().push_next(&mut out),
                );
            }
            out.p_next = ptr::null_mut();
        }
        out
    }

    pub(super) fn enabled(&self) -> bool {
        self.enabled != 0
    }
}

impl Logical {
    pub(in crate::gpu) fn texture_copy_format(
        &self,
        format: vk::Format,
        aspect: vk::ImageAspectFlags,
    ) -> Result<(), &'static str> {
        if aspect == vk::ImageAspectFlags::COLOR || self.texture_compute.is_none() {
            return Ok(());
        }
        if !self.maintenance10 {
            return Err("depth-stencil-copy-maintenance10-disabled");
        }
        let required = match aspect {
            vk::ImageAspectFlags::DEPTH => DEPTH_COPY_ON_COMPUTE,
            vk::ImageAspectFlags::STENCIL => STENCIL_COPY_ON_COMPUTE,
            _ => return Err("copy-aspect"),
        };
        let features = self.formats.optimal_features2(format);
        if features.as_raw() & required != 0 {
            Ok(())
        } else {
            Err("depth-stencil-copy-compute-format")
        }
    }
}
