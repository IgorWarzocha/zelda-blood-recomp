//! Descriptor-heap capability on current Vulkan hardware.
use super::{adapter::Adapter, descriptor_heap, instance::Loaded};
use crate::Error;
use ash::vk;

pub(super) struct Native {
    pub heap: descriptor_heap::Heap,
}

impl Native {
    pub(super) fn load(
        loaded: &Loaded,
        adapter: &Adapter,
        device: &ash::Device,
    ) -> Result<Self, Error> {
        Ok(Self {
            heap: descriptor_heap::Heap::load(loaded.instance(), adapter.physical, device)?,
        })
    }
}

pub(in crate::gpu) fn supported(loaded: &Loaded, adapter: &Adapter) -> bool {
    let mut heap = descriptor_heap::Features::default();
    let mut maintenance = vk::PhysicalDeviceMaintenance5FeaturesKHR::default();
    let mut query = vk::PhysicalDeviceFeatures2::default()
        .push_next(&mut heap)
        .push_next(&mut maintenance);
    unsafe {
        loaded
            .instance()
            .get_physical_device_features2(adapter.physical, &mut query);
    }
    let mut heap_properties = descriptor_heap::Properties::default();
    unsafe {
        loaded.instance().get_physical_device_properties2(
            adapter.physical,
            &mut vk::PhysicalDeviceProperties2::default().push_next(&mut heap_properties),
        );
    }
    heap.descriptor_heap != 0
        && maintenance.maintenance5 != 0
        && heap_properties.max_push_data >= 32
        && [
            heap_properties.sampler_alignment,
            heap_properties.resource_alignment,
            heap_properties.sampler_descriptor_alignment,
            heap_properties.image_descriptor_alignment,
            heap_properties.buffer_descriptor_alignment,
        ]
        .into_iter()
        .all(|v| v.is_power_of_two() && v <= 8)
}
