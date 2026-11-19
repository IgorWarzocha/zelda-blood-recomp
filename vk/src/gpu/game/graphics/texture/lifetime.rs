//! Logical removal stays distinct from physically retiring native resources.
use super::*;

impl GameRenderer {
    pub(in crate::gpu::game) fn has_texture_views(&self, id: u64) -> bool {
        self.graphics.image_view_owners.contains(id)
    }

    pub fn destroy_sampler(&mut self, id: u64) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let sampler = self.graphics.samplers.remove(&id).ok_or(Error::Missing)?;
        self.graphics.invalidate_descriptor_recipes();
        self.defer_release(move |device| unsafe { device.destroy_sampler(sampler.handle, None) });
        Ok(())
    }

    pub fn destroy_texture_view(&mut self, id: u64) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let view = self.graphics.views.remove(&id).ok_or(Error::Missing)?;
        self.graphics.invalidate_descriptor_recipes();
        self.graphics.image_view_owners.remove(view.image);
        let image = self.graphics.images[&view.image].handle;
        self.defer_image_release(image, move |device| unsafe {
            device.destroy_image_view(view.handle, None)
        })
    }

    pub fn destroy_texture(&mut self, id: u64) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if self.graphics.image_view_owners.contains(id) {
            return Err(Error::Phase);
        }
        let image = self.graphics.images.remove(&id).ok_or(Error::Missing)?;
        self.dependencies
            .forget(super::super::super::dependencies::Resource::Image(
                image.handle,
                image.aspect,
            ));
        // A presentation handoff changes the renderer/ID, not this allocation's
        // accounting owner. Charge exactly once until its deferred use retires.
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
            // Idle storage remains physically charged until pool trim destroys
            // it. This ends only the dependency on an outstanding GPU use.
            allocation_total
                .retiring
                .fetch_sub(bytes, std::sync::atomic::Ordering::AcqRel);
        })
    }
}
