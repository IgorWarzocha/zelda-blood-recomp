//! Driver heap pressure shared by residency and presentation, independent of WSI.
use super::{GameRenderer, submission::DeviceLifetime};
use ash::vk;
use std::{
    sync::Mutex,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Samples(Mutex<Option<(Instant, [u64; 3])>>);

type Headroom = (Option<[u64; 2]>, Option<platform::memory::MemoryPressure>);

/// Advisory headroom shared by all growth paths on the logical device,
/// including the presentation peer. Never used as a physical memory grant.
#[derive(Default)]
pub(super) struct CapacitySamples(Mutex<Option<(Instant, Headroom)>>);

impl DeviceLifetime {
    pub(super) fn runtime_memory_headroom(
        &self,
        physical: vk::PhysicalDevice,
    ) -> (Option<[u64; 2]>, Option<u64>) {
        let (device, host) = self.runtime_memory_capacity(physical);
        (device, host.map(|pressure| pressure.available_bytes))
    }

    pub(super) fn runtime_memory_capacity(&self, physical: vk::PhysicalDevice) -> Headroom {
        let mut sample = self
            .capacity_samples
            .0
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if let Some((at, value)) = *sample
            && at.elapsed() < Duration::from_millis(250)
        {
            return value;
        }
        let device = self
            .logical
            .memory_budget
            .then(|| local(self.loaded.instance(), physical))
            .filter(|value| value[1] != 0);
        let host = platform::memory::memory_headroom();
        let value = (device, host);
        *sample = Some((Instant::now(), value));
        value
    }
}

impl GameRenderer {
    /// Estimated device-local usage and process budget from the driver. This
    /// includes buffers, idle pools and driver allocations, not just textures.
    pub fn device_memory_budget(&self) -> Option<[u64; 2]> {
        self.device_memory_sample()
            .map(|[usage, budget, _]| [usage, budget])
    }

    /// Keep the image counter in the same sample as total driver usage; using
    /// a later counter would misclassify newly allocated/freed images as buffers.
    pub(super) fn device_memory_sample(&self) -> Option<[u64; 3]> {
        if !self.logical.memory_budget {
            return None;
        }
        let mut cached = self
            .memory_budget
            .0
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        if let Some((at, sample)) = *cached
            && at.elapsed() < Duration::from_millis(500)
        {
            return (sample[1] != 0).then_some(sample);
        }
        let [used, budget] = local(self.loaded.instance(), self.adapter.physical);
        let sample = [used, budget, self.allocated_texture_bytes()];
        *cached = Some((Instant::now(), sample));
        (sample[1] != 0).then_some(sample)
    }
}

pub(super) fn local(instance: &ash::Instance, physical: vk::PhysicalDevice) -> [u64; 2] {
    let mut budget = vk::PhysicalDeviceMemoryBudgetPropertiesEXT::default();
    let mut properties = vk::PhysicalDeviceMemoryProperties2::default().push_next(&mut budget);
    unsafe { instance.get_physical_device_memory_properties2(physical, &mut properties) };
    let memory = properties.memory_properties;
    let mut sample = [0u64; 2];
    for (index, heap) in memory.memory_heaps[..memory.memory_heap_count as usize]
        .iter()
        .enumerate()
    {
        if heap.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL) {
            sample[0] = sample[0].saturating_add(budget.heap_usage[index]);
            sample[1] = sample[1].saturating_add(budget.heap_budget[index]);
        }
    }
    sample
}
