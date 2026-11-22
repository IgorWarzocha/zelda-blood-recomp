//! Drive exact first-use graphics creates without borrowing guest/device state.
use super::*;
use crate::native_threads::Wake;
use nvn::{GraphicsJob, GraphicsStage};
mod admission;
pub(in crate::graphics::guest_commands) use admission::Demand;
use admission::Pool;

#[derive(Default)]
pub(super) struct Compiler {
    wake: Option<Arc<Wake>>,
    pool: Option<Pool>,
    demand: Demand,
    restored: usize,
    queued: usize,
}

impl Compiler {
    pub fn bind_wake(&mut self, wake: Arc<Wake>) {
        self.wake = Some(wake);
    }

    pub fn demand(&self) -> Demand {
        self.demand.clone()
    }

    pub fn start(
        &mut self,
        key: &Key,
        device: &PipelineCompiler,
        executable: Executable<'_>,
        remember: impl FnOnce() -> Result<Option<startup::record::Observation>, BootFault>,
    ) -> Result<Installed, BootFault> {
        let ((pipeline, mut job), effects) = key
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
        let probe = job.try_cached();
        platform::frame_trace::event(
            "nvn_graphics_pso",
            format_args!(
                "phase=cache_probe pso={pso} supported={} result={probe:?}",
                device.caps().pipeline_cache_control,
            ),
        );
        match probe {
            Ok(true) => {
                self.restored += 1;
                if self.restored.is_power_of_two() {
                    eprintln!("nvn: live graphics cache-only installs={}", self.restored);
                }
            }
            Err(error) => job.reject(error),
            Ok(false) => {
                if self.pool.is_none() {
                    let wake = self
                        .wake
                        .as_ref()
                        .ok_or_else(|| fault("missing graphics compiler wake"))?;
                    self.pool = Some(Pool::start(wake, &self.demand)?);
                }
                self.pool.as_ref().unwrap().enqueue(job)?;
                self.queued += 1;
                if self.queued.is_power_of_two() {
                    eprintln!("nvn: live graphics cold requests queued={}", self.queued);
                }
            }
        }
        Ok(Installed {
            pipeline,
            effects,
            prepared: false,
        })
    }
}

struct Words(Arc<n::Artifact>);
impl AsRef<[u32]> for Words {
    fn as_ref(&self) -> &[u32] {
        &self.0.spirv
    }
}
type Work = GraphicsJob<Words>;
