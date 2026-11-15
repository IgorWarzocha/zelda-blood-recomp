//! Host presentation uses a second same-family queue where supported.
use super::{Adapter, Loaded};

pub(super) fn host(device: &ash::Device, family: u32, count: usize) -> ash::vk::Queue {
    unsafe { device.get_device_queue(family, count as u32 - 1) }
}

pub(super) fn priorities(loaded: &Loaded, adapter: &Adapter) -> Vec<f32> {
    let families = unsafe {
        loaded
            .instance()
            .get_physical_device_queue_family_properties(adapter.physical)
    };
    let count = families[adapter.family as usize].queue_count.min(2);
    if count == 1 {
        eprintln!(
            "vk: independent host UI shares the single graphics queue; command ownership remains separate, long guest GPU work can delay host redraws"
        );
    }
    vec![1.0; count as usize]
}
