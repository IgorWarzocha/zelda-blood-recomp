//! Renderer installation and physical retirement, not immutable compilation.
use super::*;
use crate::gpu::game::native::NativePipelineOptions;

impl GameRenderer {
    pub(in crate::gpu::game) fn install_graphics_native_inner(
        &mut self,
        id: u64,
        spec: &GraphicsPipeline<'_>,
        options: NativePipelineOptions,
    ) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if self.graphics.pipelines.contains_key(&id) {
            return Err(Error::Phase);
        }
        let mut permit = if options.cache_only {
            None
        } else {
            let words = spec
                .stages
                .iter()
                .fold(0usize, |sum, stage| sum.saturating_add(stage.spirv.len()));
            Some(
                platform::memory::CompilationPermit::try_acquire_driver_for(
                    words,
                    platform::memory::DriverKind::Graphics,
                )
                .map_err(|error| {
                    eprintln!("vk: live graphics admission failed id={id}: {error}");
                    Error::Memory
                })?,
            )
        };
        let pipeline = self.compiler().build_graphics_native(
            spec,
            &self.logical.pipeline_cache,
            Some(id),
            options,
        )?;
        if let Some(permit) = &mut permit {
            permit.driver_completed();
        }
        self.graphics.pipelines.insert(id, pipeline);
        Ok(())
    }

    pub fn install_graphics(&mut self, id: u64, spec: &GraphicsPipeline<'_>) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        if self.graphics.pipelines.contains_key(&id) {
            return Err(Error::Phase);
        }
        let pipeline = self
            .compiler()
            .build_graphics(spec, &self.logical.pipeline_cache, Some(id))
            .map_err(|error| {
                eprintln!("vk.pipeline_failure install_id={id} error={error:?}");
                error
            })?;
        self.graphics.pipelines.insert(id, pipeline);
        Ok(())
    }

    pub(in crate::gpu::game::graphics) fn compiler(&self) -> GraphicsCompiler {
        GraphicsCompiler {
            logical: self.logical.clone(),
            lifetime: self.lifetime.clone(),
        }
    }

    pub(in crate::gpu::game::graphics) fn build_overlay_pipeline(
        &self,
        spec: &GraphicsPipeline<'_>,
    ) -> Result<Pipeline, Error> {
        let cache = self.logical.pipeline_cache.utility(&self.logical.device);
        self.compiler().build_graphics(spec, cache, None)
    }
    pub fn destroy_graphics(&mut self, id: u64) -> Result<(), Error> {
        if self.is_faulted() {
            return Err(Error::Device);
        }
        let pipeline = self.graphics.pipelines.remove(&id).ok_or(Error::Missing)?;
        self.defer_release(move |device| pipeline.destroy(device));
        Ok(())
    }
}
