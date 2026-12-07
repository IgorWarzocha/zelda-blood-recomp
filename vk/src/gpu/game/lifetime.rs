//! Renderer-local resources retire before the shared device owner.
use super::GameRenderer;
use std::sync::atomic::Ordering;

impl Drop for GameRenderer {
    fn drop(&mut self) {
        // The host worker owns its command pool and may still use the device.
        drop(self.host_presenter.take());
        let peer = self.lifetime.is_presentation_peer();
        let idle = if peer {
            self.submitted()
                .map_or(Ok(()), |ticket| self.wait_submitted(ticket).map(|_| ()))
                .and_then(|()| self.retire_guest_swapchain())
        } else {
            unsafe { self.logical.device.device_wait_idle() }.map_err(|_| crate::Error::Device)
        };
        if idle.is_err() {
            self.retain_failed_teardown();
            return;
        }
        self.lifetime.idle_proven.store(true, Ordering::Release);
        if self.destroy_submissions().is_err() {
            self.retain_failed_teardown();
            return;
        }
        self.graphics.destroy(&self.logical.device);
        let _ = self
            .lifetime
            .resident_descriptors
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        if peer {
            unsafe {
                self.logical
                    .device
                    .destroy_command_pool(self.command_pool, None)
            };
        }
        self.lifetime.destroy_surface();
    }
}
