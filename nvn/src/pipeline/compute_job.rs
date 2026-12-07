//! Exact compute creation lends an immutable artifact to one deferred producer.
use super::*;

pub struct ComputeJob<S> {
    pipeline: Pipeline,
    words: S,
    constants: Box<[(u32, u32)]>,
    subgroup32: bool,
    full_subgroups: bool,
}

impl PipelineCompiler {
    pub fn defer_compute_artifact<S: AsRef<[u32]>>(
        &self,
        words: S,
        shader: &DeviceShaderStage<'_>,
        bindings: &[BindingLayout],
        fingerprint: &[u8; 32],
    ) -> Result<(Pipeline, ComputeJob<S>), Error> {
        if shader.stage != vk::ShaderStageFlags::COMPUTE {
            return Err(Error::Invalid("non-compute stage in compute pipeline"));
        }
        let heap = BindingLayout::compute_heap(bindings, self.caps());
        if !heap && bindings.iter().any(|row| row.runtime) {
            eprintln!("nvn.compute_heap declined runtime bindings={bindings:?}");
        }
        let schema;
        let bindings = if heap && bindings.iter().any(|row| row.runtime && row.count != 0) {
            schema = bindings
                .iter()
                .map(|row| row.heap_row())
                .collect::<Vec<_>>();
            schema.as_slice()
        } else {
            bindings
        };
        let mut pipeline = self.layout(
            bindings,
            vk::PipelineBindPoint::COMPUTE,
            shader.stage,
            None,
            false,
            heap,
            None,
        )?;
        Arc::get_mut(&mut pipeline.0)
            .expect("unpublished compute pipeline")
            .compute_fingerprint = Some(*fingerprint);
        let job = ComputeJob {
            pipeline: pipeline.clone(),
            words,
            constants: shader.specialization.into(),
            subgroup32: shader.subgroup32,
            full_subgroups: shader.full_subgroups,
        };
        Ok((pipeline, job))
    }
}

impl<S: AsRef<[u32]>> ComputeJob<S> {
    pub(super) fn install(self, cache_only: bool) -> Result<(), Error> {
        let handle = self.create(cache_only)?;
        self.publish(Ok(handle));
        Ok(())
    }

    pub fn pipeline_identity(&self) -> usize {
        self.pipeline.identity()
    }

    pub fn words(&self) -> usize {
        self.words.as_ref().len()
    }

    /// A miss retains this original producer and never enters cold compilation.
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

    pub fn compile(self) -> bool {
        if self.pipeline.installed() {
            return true;
        }
        let result = self.create(false).map_err(Error::from);
        let success = result.is_ok();
        self.publish(result);
        success
    }

    pub fn reject(self, error: Error) {
        self.publish(Err(error));
    }

    fn create(&self, cache_only: bool) -> Result<vk::Pipeline, vk::Result> {
        let pipeline = &self.pipeline.0;
        let ctx = &pipeline.ctx;
        let fingerprint = pipeline.compute_fingerprint.as_ref().unwrap();
        let shader = DeviceShaderStage {
            stage: vk::ShaderStageFlags::COMPUTE,
            spirv: self.words.as_ref(),
            specialization: &self.constants,
            subgroup32: self.subgroup32,
            full_subgroups: self.full_subgroups,
        };
        unsafe {
            create_device_compute_artifact(
                &ctx.vk,
                pipeline.layout,
                &shader,
                pipeline.heap.as_ref().map(|plan| &plan.vk),
                ctx.artifacts.get().map(|a| (a, fingerprint)),
                cache_only,
                ctx.renderer
                    .compute_capture(Some(fingerprint), "nvn.native_compute"),
            )
        }
        .inspect(|&handle| {
            self.pipeline
                .trace_execution_create(handle, "compute", cache_only)
        })
    }

    fn publish(&self, result: Result<vk::Pipeline, Error>) {
        self.pipeline
            .0
            .executable
            .set(result)
            .expect("one compute producer");
    }
}

impl<S> Drop for ComputeJob<S> {
    fn drop(&mut self) {
        // Pending ordered consumers must observe a terminal verdict on unwind.
        let _ = self
            .pipeline
            .0
            .executable
            .set(Err(Error::Invalid("compute creation abandoned")));
    }
}
