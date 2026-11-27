//! A cached image-view handle owns its device, never a current Surface or Context.
use super::{TextureView, TextureViewInfo, views::Publication};
use crate::{Surface, WeakSurface};
use ash::vk;
use native_vk::graphics::{HeapDescriptor, RetainedDevice};
use std::sync::Arc;

#[derive(Clone)]
pub(crate) struct RetainedView(pub(super) Arc<Physical>);

pub(super) struct Physical {
    pub handle: vk::ImageView,
    pub info: TextureViewInfo,
    pub heap: [Option<HeapDescriptor>; 2],
    image: WeakSurface,
    device: RetainedDevice,
    // The original Image nominates this cell weakly; it nominates us weakly.
    _publication: Arc<Publication>,
}

impl RetainedView {
    pub(super) fn new(
        surface: &Surface,
        handle: vk::ImageView,
        info: TextureViewInfo,
        heap: [Option<HeapDescriptor>; 2],
        publication: Arc<Publication>,
    ) -> Self {
        Self(Arc::new(Physical {
            handle,
            info,
            heap,
            image: surface.downgrade(),
            device: surface.0.ctx.renderer.clone(),
            _publication: publication,
        }))
    }
    pub(crate) fn identity(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }
    pub(crate) fn diagnostic_owner(&self) -> std::sync::Weak<dyn Send + Sync> {
        Arc::downgrade(&self.0) as std::sync::Weak<dyn Send + Sync>
    }
    pub(crate) fn handle(&self) -> vk::ImageView {
        self.0.handle
    }
    /// A nomination only: the current invocation still owns the matched Surface.
    pub(crate) fn live(&self) -> bool {
        self.0.image.is_live()
    }
    pub(crate) fn matches(&self, view: &TextureView) -> bool {
        Arc::ptr_eq(&self.0, &view.0.physical.0) && self.0.image.matches(view.surface())
    }
    pub(crate) fn retained_bytes(&self) -> u64 {
        // Vulkan exposes no image-view allocation size. The reserve bounds
        // native handle overhead; shared descriptor heaps have their own budget.
        const NATIVE_VIEW_RESERVE: usize = 4096;
        (NATIVE_VIEW_RESERVE
            + std::mem::size_of::<Physical>()
            + std::mem::size_of::<Publication>()
            + self
                .0
                .heap
                .iter()
                .flatten()
                .map(HeapDescriptor::metadata_bytes)
                .sum::<usize>()) as u64
    }
}

impl Drop for Physical {
    fn drop(&mut self) {
        // Current submissions own their Surface independently through completion.
        // An idle view may outlive its original image but can no longer match.
        unsafe { self.device.device().destroy_image_view(self.handle, None) };
    }
}
