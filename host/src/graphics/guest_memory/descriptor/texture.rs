//! A registered slot owns immutable view metadata across admitted book revisions.
//! These cells retain successful construction; generation/scope grants use.
use super::*;
use std::sync::{
    OnceLock,
    atomic::{AtomicU64, Ordering},
};

static BUILDS: AtomicU64 = AtomicU64::new(0);
static LENDS: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
pub(super) struct Views {
    sampled: OnceLock<Arc<PreparedTextureView>>,
    array: OnceLock<Option<Arc<PreparedTextureView>>>,
    storage: OnceLock<Arc<PreparedTextureView>>,
}

#[derive(Clone)]
pub(in crate::graphics) struct DescriptorTexture(Arc<RegisteredSlot>);

impl std::ops::Deref for DescriptorTexture {
    type Target = TextureBinding;

    fn deref(&self) -> &TextureBinding {
        let Registered::Texture(binding) = &self.0.value else {
            unreachable!("texture receipt names a registered texture");
        };
        binding
    }
}

impl DescriptorTexture {
    pub(super) fn from_slot(slot: &Arc<RegisteredSlot>) -> Option<Self> {
        matches!(&slot.value, Registered::Texture(_)).then(|| Self(slot.clone()))
    }

    pub(in crate::graphics) fn prepare_view(
        &self,
        usage: TextureUsage,
    ) -> Result<Arc<PreparedTextureView>, BootFault> {
        let cell = match usage {
            TextureUsage::Sampled => &self.0.views.sampled,
            TextureUsage::Storage => &self.0.views.storage,
            _ => return Ok(Arc::new(TextureBinding::prepare_view(self, usage)?)),
        };
        if let Some(view) = cell.get() {
            LENDS.fetch_add(1, Ordering::Relaxed);
            return Ok(view.clone());
        }
        // Pure format/subresource validation occurs at its original first use.
        // Failures are returned and never installed in the immutable cell.
        let view = Arc::new(TextureBinding::prepare_view(self, usage)?);
        BUILDS.fetch_add(1, Ordering::Relaxed);
        Ok(cell.get_or_init(|| view).clone())
    }

    pub(in crate::graphics) fn sampled_array_view(
        &self,
    ) -> Result<Option<Arc<PreparedTextureView>>, BootFault> {
        let cell = &self.0.views.array;
        if let Some(view) = cell.get() {
            LENDS.fetch_add(1, Ordering::Relaxed);
            return Ok(view.clone());
        }
        let sampled = self.prepare_view(TextureUsage::Sampled)?;
        let view = if sampled.info().kind == nvn::abi::ImageViewType::TYPE_2D {
            sampled.sampled_array_view().map(|view| {
                BUILDS.fetch_add(1, Ordering::Relaxed);
                Arc::new(view)
            })
        } else {
            Some(sampled)
        };
        // None is a proven incompatible array shape, not a cached failure.
        Ok(cell.get_or_init(|| view).clone())
    }

    pub(in crate::graphics) fn sampled_ready(&self, array: bool) -> bool {
        self.descriptor_target() == 10
            || if array {
                self.0.views.array.get().is_some()
            } else {
                self.0.views.sampled.get().is_some()
            }
    }

    pub(in crate::graphics) fn totals() -> (u64, u64) {
        (
            BUILDS.load(Ordering::Relaxed),
            LENDS.load(Ordering::Relaxed),
        )
    }
}
