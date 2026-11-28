//! Logical removal stays distinct from physically retiring native resources.
use super::*;

impl GameRenderer {
    pub fn destroy_texture(&mut self, id: u64) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let image = self.graphics.images.remove(&id).ok_or(Error::Missing)?;
        self.dependencies
            .forget(super::super::super::dependencies::Resource::Image(
                image.handle,
                image.aspect,
            ));
        let allocation_total = image.allocation_total.clone();
        let bytes = image.allocation_bytes;
        allocation_total
            .retiring
            .fetch_add(bytes, std::sync::atomic::Ordering::AcqRel);
        let lifetime = self.lifetime.clone();
        self.defer_image_release(image.handle, move |device| {
            lifetime
                .image_pool
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .put(device, image);
            allocation_total
                .retiring
                .fetch_sub(bytes, std::sync::atomic::Ordering::AcqRel);
        })
    }
}
