//! Native graphics uses the same bounded compiler/cache/installation scheduler
//! as compute. Only immutable capability context and owned recipes are shared.
use super::{super::GameRenderer, GraphicsPipelinePreparation};
use crate::Error;

/// Driver-created, not installed and never submitted. Retains linked libraries.
pub(in crate::gpu::game) struct PreparedNative(super::pipeline::Pipeline);

impl PreparedNative {
    pub(in crate::gpu::game) fn destroy(self, device: &ash::Device) {
        self.0.destroy(device);
    }

    pub(in crate::gpu::game) fn install(
        self,
        owner: &mut GameRenderer,
        id: u64,
    ) -> Result<(), Error> {
        if owner.graphics.pipelines.contains_key(&id) {
            self.destroy(&owner.logical.device);
            return Err(Error::Phase);
        }
        owner.graphics.pipelines.insert(id, self.0);
        Ok(())
    }
}

impl GameRenderer {
    pub(in crate::gpu::game) fn native_graphics_worker(
        &self,
    ) -> impl Fn(
        &GraphicsPipelinePreparation,
        super::super::native::NativePipelineOptions,
    ) -> Result<PreparedNative, Error>
    + Send
    + Sync
    + 'static {
        let compiler = self.compiler();
        move |job, options| {
            job.with_spec(|spec| {
                compiler.build_graphics_native(
                    spec,
                    &compiler.logical.pipeline_cache,
                    Some(job.id),
                    options,
                )
            })
            .map(PreparedNative)
        }
    }

    pub fn install_graphics_preparation(
        &mut self,
        jobs: &[GraphicsPipelinePreparation],
        mut progress: impl FnMut(&mut Self, u64, usize, usize) -> bool,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let mut ids = std::collections::HashSet::new();
        for job in jobs {
            if self.graphics.pipelines.contains_key(&job.id) || !ids.insert(job.id) {
                return Err(Error::Phase);
            }
        }
        let compiler = self.compiler();
        super::super::pipeline_preparation::run(
            self,
            "graphics",
            jobs.len(),
            |index| {
                (
                    !jobs[index].bindings.is_empty(),
                    jobs[index]
                        .stages
                        .iter()
                        .map(|stage| stage.spirv.len())
                        .sum(),
                )
            },
            |index, cache| {
                jobs[index]
                    .with_spec(|spec| compiler.build_graphics(spec, cache, Some(jobs[index].id)))
            },
            |owner, index, pipeline, ready, total| {
                let id = jobs[index].id;
                owner.graphics.pipelines.insert(id, pipeline);
                progress(owner, id, ready, total)
            },
            |pipeline, device| pipeline.destroy(device),
        )
    }
}
