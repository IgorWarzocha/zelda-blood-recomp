//! A draw owns its entire known image set before any native allocation.
use super::*;
use crate::native::DeviceSession;

impl Executor {
    pub(super) fn native_graphics_samples(
        &self,
        runtime: &DeviceSession,
        targets: &super::super::state::TargetSet,
    ) -> Result<u32, Error> {
        if let Some(samples) = targets.samples.get() {
            return Ok(*samples);
        }
        let mut samples = None;
        for attached in &targets.active {
            let texture = runtime
                .shared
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
        Ok(*targets.samples.get_or_init(|| samples.unwrap_or(1)))
    }

    pub(super) fn prepare_native_graphics_resources(
        &mut self,
        runtime: &DeviceSession,
        state: &Snapshot,
        sources: &[BoundSource],
        timing: &mut Span,
    ) -> Result<Vec<native_shader::StageImages>, Error> {
        let targets = state
            .targets
            .as_ref()
            .ok_or_else(|| Error::Unsupported("NVN draw without render target state".into()))?;
        for attached in &targets.active {
            self.protect_texture(attached.serial.value());
        }
        // All stages plan/protect before source admission or allocation. A
        // vertex allocation must not evict this draw's later fragment directory.
        // Ordinary stage preparation revalidates the plan and every source.
        self.prepare_native_graphics_images(
            runtime,
            sources.iter().map(|bound| bound.source.as_ref()),
            &targets.active,
            timing,
        )
    }
}
