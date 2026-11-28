mod create;
mod lifetime;
pub(in crate::gpu::game) mod pool;
use super::super::GameRenderer;
use super::TextureSpec;
use crate::Error;
use ash::vk;

/// These counters follow allocations through handoff, retirement and pool reuse.
#[derive(Default)]
pub(super) struct AllocationTotals {
    allocated: std::sync::atomic::AtomicU64,
    retiring: std::sync::atomic::AtomicU64,
}

pub(in super::super) struct Texture {
    pub handle: vk::Image,
    pub memory: crate::gpu::memory::GpuAllocation,
    pub allocation_bytes: u64,
    allocation_total: std::sync::Arc<AllocationTotals>,
    pub format: vk::Format,
    pub extent: vk::Extent3D,
    pub levels: u32,
    pub layers: u32,
    pub aspect: vk::ImageAspectFlags,
    pub initialized: Vec<vk::ImageAspectFlags>,
    pub generation: u64,
    pub samples: vk::SampleCountFlags,
    pub kind: vk::ImageType,
    pool_key: pool::Key,
}
impl Texture {
    pub(in super::super) fn destroy(self, device: &ash::Device) {
        unsafe {
            device.destroy_image(self.handle, None);
            drop(self.memory);
        }
        self.allocation_total
            .allocated
            .fetch_sub(self.allocation_bytes, std::sync::atomic::Ordering::AcqRel);
    }
}
pub(super) fn aspect(format: vk::Format) -> vk::ImageAspectFlags {
    match format {
        vk::Format::D16_UNORM | vk::Format::X8_D24_UNORM_PACK32 | vk::Format::D32_SFLOAT => {
            vk::ImageAspectFlags::DEPTH
        }
        vk::Format::S8_UINT => vk::ImageAspectFlags::STENCIL,
        vk::Format::D16_UNORM_S8_UINT
        | vk::Format::D24_UNORM_S8_UINT
        | vk::Format::D32_SFLOAT_S8_UINT => {
            vk::ImageAspectFlags::DEPTH | vk::ImageAspectFlags::STENCIL
        }
        _ => vk::ImageAspectFlags::COLOR,
    }
}

fn format_class(format: vk::Format) -> Option<u64> {
    match format.as_raw() {
        1 => Some(1),
        2..=8 => Some(2),
        9..=123 => super::vertex_format_bytes(format),
        124..=130 => Some(100 + format.as_raw() as u64),
        131..=184 => Some(1000 + (format.as_raw() as u64 - 131) / 2),
        _ => None,
    }
}

/// Formats that can natively reinterpret an uncompressed color allocation.
pub fn compatible_texture_view_formats(format: vk::Format) -> Vec<vk::Format> {
    if !(1..=123).contains(&format.as_raw()) {
        return vec![format];
    }
    let class = format_class(format);
    (1..=123)
        .map(vk::Format::from_raw)
        .filter(|&candidate| class.is_some() && format_class(candidate) == class)
        .collect()
}

impl GameRenderer {
    pub(in crate::gpu::game) fn note_texture_write(&mut self, id: u64) -> Result<(), Error> {
        let generation = self
            .graphics
            .texture_generation
            .checked_add(1)
            .ok_or(Error::Phase)?;
        let texture = self.graphics.images.get_mut(&id).ok_or(Error::Missing)?;
        texture.generation = generation;
        self.graphics.texture_generation = generation;
        Ok(())
    }

    pub fn allocated_texture_bytes(&self) -> u64 {
        self.graphics
            .texture_memory
            .allocated
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn texture_cache_budget_bytes_for(&self, additional_physical: u64) -> u64 {
        let local: u64 = self.adapter.memory.memory_heaps
            [..self.adapter.memory.memory_heap_count as usize]
            .iter()
            .filter(|heap| heap.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL))
            .map(|heap| heap.size)
            .sum();
        let budget = self.device_memory_sample().map_or_else(
            || local.saturating_sub(512 * 1024 * 1024),
            |[usage, budget, images]| {
                let other_allocations = usage.saturating_sub(images);
                budget.saturating_sub(other_allocations)
            },
        );
        let excess = self
            .allocated_texture_bytes()
            .saturating_add(additional_physical)
            .saturating_sub(budget.saturating_sub(512 * 1024 * 1024));
        if excess != 0 {
            self.lifetime
                .image_pool
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .trim(&self.logical.device, excess);
        }
        budget
    }
}
