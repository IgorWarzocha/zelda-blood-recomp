//! Drive exact first-use graphics creates without borrowing guest/device state.
use super::*;
pub(in crate::graphics::guest_commands) use crate::graphics::pipeline_work::Demand;
use crate::graphics::pipeline_work::{DriverWork, Job, Words};
use nvn::GraphicsStage;

#[derive(Default)]
pub(super) struct Compiler {
    work: DriverWork,
}

impl Compiler {
    pub fn bind_work(&mut self, work: DriverWork) {
        self.work = work;
    }

    pub fn cancel(&self) {
        self.work.cancel();
    }

    pub fn demand(&self) -> Demand {
        self.work.demand()
    }

    pub fn start(
        &self,
        key: &Key,
        device: &PipelineCompiler,
        executable: Executable<'_>,
        remember: impl FnOnce() -> Result<Option<startup::record::Observation>, BootFault>,
    ) -> Result<Installed, BootFault> {
        let ((pipeline, job), effects) = key
            .prepare(device.caps(), executable, |recipe, shaders| {
                let stages = executable
                    .artifacts
                    .into_iter()
                    .flatten()
                    .zip(shaders)
                    .map(|(a, s)| GraphicsStage::new(Words(Arc::clone(a)), s))
                    .collect();
                device
                    .defer_graphics(
                        recipe,
                        stages,
                        &key.descriptors,
                        key.fixed.samples,
                        key.fixed.rate.op,
                    )
                    .map_err(InstallError::Device)
            })
            .map_err(InstallError::boot)?;
        key.capture_shader_identities(&pipeline);
        let observation = remember()?;
        if let Some(observation) = &observation {
            pipeline.retain_graphics_recipe(observation.identity);
        }
        let pso = pipeline.identity();
        if platform::frame_trace::event_enabled("nvn_graphics_pso") {
            platform::frame_trace::event(
                "nvn_graphics_pso",
                format_args!(
                    "phase=request pso={pso} key={:016x} words={} recipe={} known={} heap={}",
                    key.trace_id(),
                    job.words(),
                    observation.as_ref().map_or("-", |r| r.name.as_str()),
                    observation.as_ref().is_some_and(|r| r.existed),
                    device.caps().graphics_descriptor_heap,
                ),
            );
        }
        self.work.start(
            Job::Graphics(job),
            device.caps().pipeline_cache_control,
            observation.as_ref().map(|record| record.name.as_str()),
        )?;
        Ok(Installed {
            pipeline,
            effects,
            prepared: std::sync::atomic::AtomicBool::new(false),
        })
    }
}
