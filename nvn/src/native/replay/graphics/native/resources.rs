//! A draw owns its entire known image set before any native allocation.
use super::*;

impl Executor {
    pub(super) fn native_graphics_samples(
        &self,
        runtime: &Runtime,
        attached: &[crate::record::AttachedTexture],
    ) -> Result<u32, Error> {
        let mut samples = None;
        for attached in attached {
            let texture = runtime
                .textures
                .get(&attached.serial.value())
                .ok_or(Error::Object(attached.serial.value()))?;
            let count = texture.desc.samples.max(1);
            if samples.is_some_and(|old| old != count) {
                return Err(Error::Unsupported(
                    "native graphics attachments have different sample counts".into(),
                ));
            }
            samples = Some(count);
        }
        Ok(samples.unwrap_or(1))
    }

    pub(super) fn prepare_native_graphics_resources(
        &mut self,
        runtime: &Runtime,
        state: &Snapshot,
        sources: &[BoundSource],
        timing: &mut Span,
    ) -> Result<Vec<native_shader::StageImages>, Error> {
        let targets = state
            .targets
            .as_ref()
            .ok_or_else(|| Error::Unsupported("NVN draw without render target state".into()))?;
        let attachments: Vec<_> = targets
            .color
            .iter()
            .take(targets.count as usize)
            .chain(std::iter::once(&targets.depth))
            .flatten()
            .copied()
            .collect();
        for attached in &attachments {
            self.protect_texture(attached.serial.value());
        }
        // All stages plan/protect before source admission or allocation. A
        // vertex allocation must not evict this draw's later fragment directory.
        // Ordinary stage preparation revalidates the plan and every source.
        self.prepare_native_graphics_images(
            runtime,
            sources.iter().map(|bound| bound.source.as_ref()),
            &attachments,
            timing,
        )
    }
}
