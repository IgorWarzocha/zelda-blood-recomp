//! Native graphics uses the same bounded compiler/cache/installation scheduler
//! as compute. Only immutable capability context and owned recipes are shared.
use super::{super::GameRenderer, GraphicsPipelinePreparation};
use crate::Error;

impl GameRenderer {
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
