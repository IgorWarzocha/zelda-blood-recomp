//! A private full-canvas postprocess lineage, ordered beside the guest lineage.
use super::*;
use crate::native::DeviceSession;
use shader::native::{self as n, ScenePostprocessStage as Stage};

pub(super) struct Cone {
    pub resources: resources::Resources,
    pub next: Stage,
    pub list: Option<PrivateBuffer>,
    pub counter: Option<PrivateBuffer>,
    pub indirect: Option<u64>,
    pub capacity: u32,
}

pub(super) struct PrivateBuffer {
    pub id: u64,
    pub bytes: u64,
    pub token: u64,
}

#[derive(Default)]
pub(super) struct ForkPreparation {
    stages: u64,
    retained: u64,
    shared_driver: u64,
}

impl Default for Cone {
    fn default() -> Self {
        Self {
            resources: Default::default(),
            next: Stage::Composite,
            list: None,
            counter: None,
            indirect: None,
            capacity: 0,
        }
    }
}

impl Executor {
    pub(in crate::native::replay) fn note_scene_fork_preparation(
        &mut self,
        retained: bool,
        shared_driver: bool,
    ) {
        if self.scene.output.is_none() {
            return;
        }
        let counts = &mut self.scene.fork_preparation;
        counts.stages += 1;
        counts.retained += u64::from(retained);
        counts.shared_driver += u64::from(shared_driver);
        if counts.stages.is_power_of_two() {
            eprintln!(
                "nvn: scene fork preparation stages={} retained={} snapshots_avoided={} private_driver_stages_avoided={}; current companion candidates only, indirect launch patches retained, not executed companions or measured speedup",
                counts.stages,
                counts.retained,
                counts.stages - counts.retained,
                counts.shared_driver,
            );
        }
    }

    pub(in crate::native::replay) fn scene_stage(
        &self,
        source: &n::Source,
    ) -> Result<Option<Stage>, Error> {
        if self.scene.captured.is_none()
            || self
                .scene
                .resolved
                .as_ref()
                .is_some_and(|resolved| resolved.consumed)
        {
            return Ok(None);
        }
        source
            .scene_postprocess_stage()
            .map_err(admission::scene_shader_error)
    }

    pub(super) fn scene_view_image(&self, view: u64) -> Result<u64, Error> {
        self.memory
            .images
            .values()
            .find_map(|texture| {
                texture
                    .views
                    .values()
                    .any(|cached| cached.id == view)
                    .then_some(texture.id)
            })
            .ok_or_else(|| {
                Error::Unsupported("scene postprocess view has no live original image".into())
            })
    }

    pub(super) fn scene_known_bindings(
        &mut self,
        runtime: &DeviceSession,
        source: &n::Source,
    ) -> Result<(), Error> {
        let analysis = source.analysis().map_err(admission::scene_shader_error)?;
        if self
            .known_native_image_handles(runtime, source, &analysis)?
            .iter()
            .any(Option::is_none)
        {
            return Err(Error::Unsupported(
                "scene postprocess has an opaque original handle".into(),
            ));
        }
        Ok(())
    }

    pub(super) fn scene_private_buffer(&mut self, bytes: u64) -> Result<PrivateBuffer, Error> {
        if bytes == 0 || bytes >= 1 << 32 {
            return Err(Error::Unsupported(
                "scene private buffer exceeds its isolated address slot".into(),
            ));
        }
        let id = self.id()?;
        // Private shader pointers occupy a separate per-branch address domain.
        // They are resolved only by that branch's immutable guarded span map.
        let token = 0xff00_0000_0000_0000u64
            .checked_add(id.checked_mul(1 << 32).ok_or(Error::Argument)?)
            .ok_or(Error::Argument)?;
        self.gpu.create_buffer(id, bytes).map_err(Error::Renderer)?;
        Ok(PrivateBuffer { id, bytes, token })
    }

    pub(super) fn retire_scene_cone(&mut self, cone: Cone) -> Result<(), Error> {
        self.scene_retire_resources(cone.resources)?;
        for buffer in cone.list.into_iter().chain(cone.counter) {
            self.gpu
                .destroy_buffer(buffer.id)
                .map_err(Error::Renderer)?;
        }
        if let Some(indirect) = cone.indirect {
            self.gpu.destroy_buffer(indirect).map_err(Error::Renderer)?;
        }
        Ok(())
    }
}
