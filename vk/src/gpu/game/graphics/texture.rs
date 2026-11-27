mod copy;
mod create;
mod format_support;
mod lifetime;
pub(in crate::gpu::game) mod pool;
pub(super) mod sampler;
mod transfer;
mod view;
use super::super::GameRenderer;
use super::{TextureSpec, TextureView};
use crate::Error;
use ash::vk;
pub(super) use view::View;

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
    pub usage: vk::ImageUsageFlags,
    pub initialized: Vec<vk::ImageAspectFlags>,
    pub generation: u64,
    pub samples: vk::SampleCountFlags,
    pub kind: vk::ImageType,
    pub cube: bool,
    pub attachment_slices: bool,
    pool_key: pool::Key,
}
impl Texture {
    pub(super) fn view_formats(&self) -> &[vk::Format] {
        &self.pool_key.formats
    }

    pub(super) fn view_extent(&self, view: &View) -> vk::Extent3D {
        let (bw, bh) = if block_view_compatible(self.format, view.format) {
            let (w, h, _) = super::upload::block(self.format).unwrap();
            (w, h)
        } else {
            (1, 1)
        };
        vk::Extent3D {
            width: (self.extent.width >> view.base_level).max(1).div_ceil(bw),
            height: (self.extent.height >> view.base_level).max(1).div_ceil(bh),
            depth: (self.extent.depth >> view.base_level).max(1),
        }
    }

    pub(in super::super) fn destroy(self, device: &ash::Device) {
        unsafe {
            device.destroy_image(self.handle, None);
            drop(self.memory);
        }
        self.allocation_total
            .allocated
            .fetch_sub(self.allocation_bytes, std::sync::atomic::Ordering::AcqRel);
    }
    pub(super) fn initialized(&self, view: &View) -> bool {
        (view.base_layer..view.base_layer + view.layers).all(|layer| {
            let layer = if view.depth_slice { 0 } else { layer };
            (view.base_level..view.base_level + view.levels).all(|level| {
                self.initialized[(layer * self.levels + level) as usize].contains(view.aspect)
            })
        })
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
        9..=123 => super::vertex::format_size(format).ok(),
        124..=130 => Some(100 + format.as_raw() as u64),
        131..=184 => Some(1000 + (format.as_raw() as u64 - 131) / 2),
        _ => None,
    }
}

/// Formats that can natively reinterpret an uncompressed color allocation.
/// Provision these before its first use: a later NVN descriptor may select a
/// different numeric interpretation, and Vulkan's image format list is immutable.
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

// Core Vulkan 1.1 block-texel views reinterpret bits, not decoded colors.
// Unlike ordinary mutable views, their compatibility is by block byte size.
fn block_view_compatible(base: vk::Format, view: vk::Format) -> bool {
    match (super::upload::block(base), super::upload::block(view)) {
        (Ok((bw, bh, bytes)), Ok((1, 1, view_bytes))) => (bw > 1 || bh > 1) && bytes == view_bytes,
        _ => false,
    }
}
impl GameRenderer {
    pub(in crate::gpu::game::graphics) fn note_texture_write(
        &mut self,
        id: u64,
    ) -> Result<(), Error> {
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

    /// Includes physically retained images already removed from the ID map.
    pub fn allocated_texture_bytes(&self) -> u64 {
        self.graphics
            .texture_memory
            .allocated
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Removed images awaiting their actual last physical use. Live handed-off
    /// images and completed idle pool allocations are not retirement debt.
    pub fn retiring_texture_bytes(&self) -> u64 {
        self.graphics
            .texture_memory
            .retiring
            .load(std::sync::atomic::Ordering::Acquire)
    }

    pub fn texture_allocation_bytes(&self, id: u64) -> Result<u64, Error> {
        self.graphics
            .images
            .get(&id)
            .map(|image| image.allocation_bytes)
            .ok_or(Error::Missing)
    }

    /// Host recording identity, not physical completion or a pixel readback.
    pub fn texture_write_generation(&self, id: u64) -> Result<u64, Error> {
        self.graphics
            .images
            .get(&id)
            .map(|image| image.generation)
            .ok_or(Error::Missing)
    }

    /// Keep substantial VRAM residency without consuming the entire desktop.
    pub fn texture_cache_budget_bytes(&self) -> u64 {
        self.texture_cache_budget_bytes_for(0)
    }

    /// Reclaim completed idle allocations before admitting new physical bytes.
    pub fn texture_cache_budget_bytes_for(&self, additional_physical: u64) -> u64 {
        let local: u64 = self.adapter.memory.memory_heaps
            [..self.adapter.memory.memory_heap_count as usize]
            .iter()
            .filter(|heap| heap.flags.contains(vk::MemoryHeapFlags::DEVICE_LOCAL))
            .map(|heap| heap.size)
            .sum();
        let budget = self.device_memory_sample()
            .map_or_else(|| {
                static REPORTED: std::sync::Once = std::sync::Once::new();
                REPORTED.call_once(|| eprintln!("vk: live device memory budget unavailable; image allowance uses physical local heap minus 512 MiB reserve, not measured free memory"));
                local.saturating_sub(512 * 1024 * 1024)
            }, |[usage, budget, images]| {
                let other_allocations = usage.saturating_sub(images);
                budget.saturating_sub(other_allocations)
            });
        // Idle allocations count as images; retire them before evicting live
        // owners when the shared physical allowance is under pressure.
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
