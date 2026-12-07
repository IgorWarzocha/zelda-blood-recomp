//! An exact graphics request can install its layout before its executable.
use super::*;
use native_vk::graphics::ColorState;

/// Own the validated SPIR-V through the driver's actual creation call.
pub struct GraphicsStage<S> {
    words: S,
    fingerprint: [u8; 32],
    stage: vk::ShaderStageFlags,
    constants: Box<[(u32, u32)]>,
    subgroup32: bool,
    full_subgroups: bool,
}

impl<S: AsRef<[u32]>> GraphicsStage<S> {
    pub fn new(words: S, stage: &DeviceShaderStage<'_>, fingerprint: [u8; 32]) -> Self {
        Self {
            words,
            fingerprint,
            stage: stage.stage,
            constants: stage.specialization.into(),
            subgroup32: stage.subgroup32,
            full_subgroups: stage.full_subgroups,
        }
    }

    fn borrow(&self) -> DeviceShaderStage<'_> {
        DeviceShaderStage {
            stage: self.stage,
            spirv: self.words.as_ref(),
            specialization: &self.constants,
            subgroup32: self.subgroup32,
            full_subgroups: self.full_subgroups,
        }
    }
}

/// Only this job can publish the executable to the reserved layout. Neither
/// construction nor destruction borrows a queue, guest mappings, or bindings.
pub struct GraphicsJob<S> {
    pipeline: Pipeline,
    recipe: GraphicsRecipe<'static>,
    bindings: Box<[vk::VertexInputBindingDescription]>,
    attributes: Box<[vk::VertexInputAttributeDescription]>,
    colors: Box<[ColorState]>,
    stages: Vec<GraphicsStage<S>>,
    samples: vk::SampleCountFlags,
    rate_op: vk::FragmentShadingRateCombinerOpKHR,
}

impl PipelineCompiler {
    pub fn defer_graphics<S: AsRef<[u32]>>(
        &self,
        recipe: &GraphicsRecipe<'_>,
        stages: Vec<GraphicsStage<S>>,
        bindings: &[BindingLayout],
        samples: vk::SampleCountFlags,
        rate_op: vk::FragmentShadingRateCombinerOpKHR,
    ) -> Result<(Pipeline, GraphicsJob<S>), Error> {
        let flags = stages
            .iter()
            .fold(vk::ShaderStageFlags::empty(), |mask, s| mask | s.stage);
        let mut pipeline = self.graphics_layout(recipe, bindings, flags, samples, true)?;
        if let Some(fp) =
            select_graphics_fingerprint(stages.iter().map(|s| (s.stage, &s.fingerprint)))
        {
            Arc::get_mut(&mut pipeline.0)
                .expect("fresh deferred graphics pipeline")
                .graphics_fingerprint = Some(fp);
        }
        let dynamic_vertex_input = pipeline.0.dynamic_vertex_input;
        let job = GraphicsJob {
            pipeline: pipeline.clone(),
            recipe: GraphicsRecipe {
                vertex_bindings: &[],
                vertex_attributes: &[],
                colors: &[],
                ..*recipe
            },
            bindings: if dynamic_vertex_input {
                Box::default()
            } else {
                recipe.vertex_bindings.into()
            },
            attributes: if dynamic_vertex_input {
                Box::default()
            } else {
                recipe.vertex_attributes.into()
            },
            colors: recipe.colors.into(),
            stages,
            samples,
            rate_op,
        };
        Ok((pipeline, job))
    }
}

impl<S: AsRef<[u32]>> GraphicsJob<S> {
    pub fn pipeline_identity(&self) -> usize {
        self.pipeline.identity()
    }

    pub fn words(&self) -> usize {
        self.stages.iter().map(|s| s.words.as_ref().len()).sum()
    }

    /// An installed cache hit is a real handle. A miss leaves this exact job
    /// intact and may only enter the cold compiler under driver admission.
    pub fn try_cached(&mut self) -> Result<bool, Error> {
        if !self.pipeline.0.ctx.caps.pipeline_cache_control {
            return Ok(false);
        }
        if self.pipeline.installed() {
            return Ok(true);
        }
        match self.create(true) {
            Ok(handle) => {
                self.publish(Ok(handle));
                Ok(true)
            }
            Err(vk::Result::PIPELINE_COMPILE_REQUIRED) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    pub fn compile(mut self) -> bool {
        if !self.pipeline.installed() {
            let result = self.create(false).map_err(Error::from);
            let success = result.is_ok();
            self.publish(result);
            return success;
        }
        true
    }

    pub fn reject(self, error: Error) {
        self.publish(Err(error));
    }

    fn create(&mut self, cache_only: bool) -> Result<vk::Pipeline, vk::Result> {
        let mut options =
            graphics_options(&self.pipeline, self.samples, false, 0, self.rate_op, false);
        options.cache_only = cache_only;
        let recipe = GraphicsRecipe {
            vertex_bindings: &self.bindings,
            vertex_attributes: &self.attributes,
            colors: &self.colors,
            ..self.recipe
        };
        let stages = self
            .stages
            .iter()
            .map(GraphicsStage::borrow)
            .collect::<Vec<_>>();
        let fingerprints = self
            .stages
            .iter()
            .map(|s| s.fingerprint)
            .collect::<Vec<_>>();
        let ctx = &self.pipeline.0.ctx;
        if gpl::GplCache::eligible(ctx, &self.pipeline.0, &stages, &fingerprints, &options) {
            ctx.gpl
                .create_or_link(
                    ctx,
                    &self.pipeline.0,
                    &recipe,
                    &stages,
                    &fingerprints,
                    &options,
                    cache_only,
                )
                .map(|linked| {
                    self.pipeline.trace_execution_create(
                        linked.executable,
                        "gpl_fast_link",
                        cache_only,
                    );
                    linked.executable
                })
        } else {
            unsafe {
                create_device_graphics(&ctx.vk, &recipe, &stages, &options, ctx.artifacts.get())
            }
            .inspect(|&handle| {
                self.pipeline
                    .trace_execution_create(handle, "monolithic", cache_only)
            })
        }
    }

    fn publish(&self, result: Result<vk::Pipeline, Error>) {
        self.pipeline
            .0
            .executable
            .set(result)
            .expect("one graphics producer");
    }
}

impl<S> Drop for GraphicsJob<S> {
    fn drop(&mut self) {
        // Cancellation/unwind must never leave a live consumer parked forever.
        let _ = self
            .pipeline
            .0
            .executable
            .set(Err(Error::Invalid("graphics creation abandoned")));
    }
}
