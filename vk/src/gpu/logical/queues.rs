//! Host presentation uses a second same-family queue where supported.
use super::{Adapter, Loaded};
use ash::vk;

pub(in crate::gpu) struct TextureCompute {
    pub family: u32,
    pub queue: vk::Queue,
    pub access: std::sync::Mutex<()>,
}

impl TextureCompute {
    pub(super) fn new(device: &ash::Device, family: u32) -> Self {
        Self {
            family,
            queue: unsafe { device.get_device_queue(family, 0) },
            access: Default::default(),
        }
    }
}

pub(super) fn host(device: &ash::Device, family: u32, count: usize) -> ash::vk::Queue {
    unsafe { device.get_device_queue(family, count as u32 - 1) }
}

pub(super) struct Plan {
    graphics: u32,
    priorities: Vec<f32>,
    compute: Option<u32>,
}

impl Plan {
    pub fn select(loaded: &Loaded, adapter: &Adapter) -> Self {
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
        let compute = families.iter().enumerate().find_map(|(index, family)| {
            (family.queue_count != 0
                && family.queue_flags.contains(vk::QueueFlags::COMPUTE)
                && !family.queue_flags.intersects(vk::QueueFlags::GRAPHICS))
            .then_some(index as u32)
        });
        Self {
            graphics: adapter.family,
            priorities: vec![1.0; count as usize],
            compute,
        }
    }

    pub fn infos(&self) -> Vec<vk::DeviceQueueCreateInfo<'_>> {
        let mut out = vec![
            vk::DeviceQueueCreateInfo::default()
                .queue_family_index(self.graphics)
                .queue_priorities(&self.priorities),
        ];
        if let Some(compute) = self.compute {
            // Compute queues guarantee (1, 1, 1) image transfer granularity
            // for decoder strips as well as whole-subresource copies.
            out.push(
                vk::DeviceQueueCreateInfo::default()
                    .queue_family_index(compute)
                    .queue_priorities(&[1.0]),
            );
        }
        out
    }

    pub fn texture(&self, device: &ash::Device) -> Option<TextureCompute> {
        self.compute
            .map(|family| TextureCompute::new(device, family))
    }

    pub fn host(&self, device: &ash::Device) -> vk::Queue {
        host(device, self.graphics, self.priorities.len())
    }
}
