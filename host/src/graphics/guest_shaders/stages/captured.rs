//! Ordered source capture owns every input needed by a native packet job.
use super::*;

#[derive(Clone)]
pub(in crate::graphics) struct Captured {
    pub(super) recipe: Arc<Recipe>,
    cache_key: Option<Arc<materials::Key>>,
}

impl Captured {
    pub(super) fn new(recipe: Arc<Recipe>, cache_key: Option<Arc<materials::Key>>) -> Self {
        Self { recipe, cache_key }
    }

    pub(in crate::graphics::guest_shaders) fn packet(
        &self,
        cache: &resident::NativeCache,
        device: &mut crate::graphics::native_backend::Preparation,
        records: Option<&nvn::RecordingPool>,
    ) -> Result<Arc<StagePacket>, BootFault> {
        self.recipe.packet(cache, device, records)
    }
}

impl Cache {
    pub(in crate::graphics::guest_shaders) fn finish(
        &mut self,
        captured: &Captured,
        scope: &DescriptorScope,
    ) {
        if let Some(key) = &captured.cache_key {
            self.selections
                .finish(key, &captured.recipe.material, scope);
        }
    }
}
