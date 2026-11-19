use super::{AstcPipeline, Decoder};
use crate::Error;

impl Decoder {
    pub(in crate::gpu::game::graphics) fn prepare(
        &mut self,
        device: &ash::Device,
        cache: &crate::gpu::pipeline_cache::PipelineCache,
    ) -> Result<(), Error> {
        if self.pipeline.is_none() {
            let cache = cache.utility(device);
            self.pipeline = Some(
                AstcPipeline::create(device, |info| cache.create_compute(device, &[info]))
                    .map_err(|result| Error::PipelineCreate {
                        result: result.as_raw(),
                    })?,
            );
        }
        Ok(())
    }
}
