//! Images enter this pool only after their last physical use completes.
use super::*;

const MAX_IDLE: u64 = 512 * 1024 * 1024;
const MAX_IMAGES: usize = 2048;

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Key {
    pub format: vk::Format,
    pub extent: (u32, u32, u32),
    pub levels: u32,
    pub layers: u32,
    pub samples: vk::SampleCountFlags,
    pub kind: vk::ImageType,
    pub flags: vk::ImageCreateFlags,
    pub usage: vk::ImageUsageFlags,
    pub list_enabled: bool,
    pub formats: Vec<vk::Format>,
}

#[derive(Default)]
pub(in crate::gpu::game) struct Pool {
    images: Vec<Texture>,
    bytes: u64,
    requests: u64,
    hits: u64,
}

impl Pool {
    pub(super) fn acquire(&mut self, key: &Key) -> Option<Texture> {
        self.requests += 1;
        let image = self
            .images
            .iter()
            .rposition(|image| &image.pool_key == key)
            .map(|index| self.images.swap_remove(index));
        if let Some(image) = &image {
            self.bytes -= image.allocation_bytes;
            self.hits += 1;
        }
        if self.requests.is_power_of_two() {
            eprintln!(
                "vk.image_pool requests={} reused={} idle_bytes={} idle_images={}; physically completed exact-spec images only",
                self.requests,
                self.hits,
                self.bytes,
                self.images.len()
            );
        }
        image
    }

    pub(super) fn put(&mut self, device: &ash::Device, image: Texture) {
        if image.allocation_bytes > MAX_IDLE {
            image.destroy(device);
            return;
        }
        while self.bytes.saturating_add(image.allocation_bytes) > MAX_IDLE
            || self.images.len() >= MAX_IMAGES
        {
            self.remove_one(device);
        }
        self.bytes += image.allocation_bytes;
        self.images.push(image);
    }

    fn remove_one(&mut self, device: &ash::Device) {
        if let Some(image) = self.images.pop() {
            self.bytes -= image.allocation_bytes;
            image.destroy(device);
        }
    }

    pub(in crate::gpu::game) fn trim(&mut self, device: &ash::Device, mut bytes: u64) {
        while bytes > 0 && !self.images.is_empty() {
            let before = self.bytes;
            self.remove_one(device);
            bytes = bytes.saturating_sub(before - self.bytes);
        }
    }

    pub(in crate::gpu::game) fn reclaim_idle(&mut self, device: &ash::Device) -> bool {
        let had_images = !self.images.is_empty();
        self.trim(device, u64::MAX);
        had_images
    }

    pub(in crate::gpu::game) fn destroy(&mut self, device: &ash::Device) {
        self.trim(device, u64::MAX);
    }
}
