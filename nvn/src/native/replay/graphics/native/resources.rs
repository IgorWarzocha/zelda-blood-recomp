//! A draw owns its entire known image set before any native allocation.
use super::*;

impl Executor {
    pub(super) fn prepare_native_graphics_resources(
        &mut self,
        runtime: &Runtime,
        state: &Snapshot,
        sources: &[BoundSource],
    ) -> Result<(), Error> {
        let targets = state
            .targets
            .as_ref()
            .ok_or_else(|| Error::Unsupported("NVN draw without render target state".into()))?;
        for attached in targets
            .color
            .iter()
            .take(targets.count as usize)
            .chain(std::iter::once(&targets.depth))
            .flatten()
        {
            self.protect_texture(attached.serial.value());
        }
        // All stages plan/protect before source admission or allocation. A
        // vertex allocation must not evict this draw's later fragment directory.
        // Ordinary stage preparation revalidates the plan and every source.
        self.prepare_native_graphics_images(
            runtime,
            sources.iter().map(|bound| bound.source.as_ref()),
        )
    }
}
