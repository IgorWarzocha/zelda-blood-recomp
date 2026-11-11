//! Ahead-of-encounter native work from actual archive programs, not PSO guesses.
use std::path::Path;

use super::{Error, Executor};

impl Executor {
    pub(super) fn prepare_archive_native(&mut self, root: &Path) -> Result<(), Error> {
        let mut plan = self
            .shaders
            .archive_preparation(root)
            .map_err(Error::Shader)?;
        let started = std::time::Instant::now();
        let mut compute = 0;
        let mut graphics = 0;
        let mut native_created = 0;
        let mut deferred_native_bindings = 0;
        loop {
            // Only this bounded source batch stays alive while the existing
            // native scheduler compiles it. Native IDs survive the next batch.
            let screen = &mut self.preparation;
            let gpu = &mut self.gpu;
            let batch = self
                .shaders
                .prepare_archive_batch(&mut plan, |done, total| {
                    if let Some(screen) = screen.as_mut() {
                        screen
                            .show(gpu, "ARCHIVE SHADERS", done, total)
                            .map_err(|error| {
                                shader::ServiceError::PreparationFailed(format!(
                                    "archive preparation display: {error:?}"
                                ))
                            })?;
                    }
                    Ok(())
                })
                .map_err(Error::Shader)?;
            let Some(batch) = batch else {
                break;
            };
            let mut native = Vec::new();
            for shader in batch {
                if shader.stage != shader::Stage::Compute {
                    graphics += 1;
                    continue;
                }
                // Source independence does not prove a runtime descriptor-table
                // cardinality or a backend feature that we do not implement.
                if shader
                    .uniform_buffers
                    .iter()
                    .chain(&shader.storage_buffers)
                    .chain(&shader.textures)
                    .chain(&shader.images)
                    .any(|r| {
                        r.native_table != 0
                            || r.set != 0
                            || r.binding == 0
                            || r.sampler_type & 0xff == 2
                    })
                {
                    deferred_native_bindings += 1;
                    continue;
                }
                compute += 1;
                native.push(shader);
            }
            if !native.is_empty() {
                // As in captured preparation, do not overlap six translator
                // GC heaps with the native compiler fan-out. The next source
                // batch restarts the same service workers when it needs them.
                self.shaders.finish_preparation();
                let before = self.installed.len();
                self.prepare_compute(native)?;
                native_created += self.installed.len() - before;
            }
            let stats = plan.stats();
            eprintln!(
                "nvn: archive native preparation classified={}/{} source_prepared={} source_deferred={} source_unsupported={} compute_candidates={compute} native_created={native_created} graphics_shader_artifacts={graphics} native_binding_deferred={deferred_native_bindings} elapsed_ms={}",
                stats.completed,
                stats.total,
                stats.prepared,
                stats.deferred,
                stats.unsupported,
                started.elapsed().as_millis()
            );
        }
        let stats = plan.stats();
        if stats.completed != stats.total {
            return Err(Error::Unsupported(
                "archive source inventory classification incomplete; not ready".into(),
            ));
        }
        self.shaders.finish_preparation();
        self.prepare_archive_graphics(root, plan.source_artifacts())?;
        eprintln!(
            "nvn: archive source classification COMPLETE classified={}/{} native_compute_created={native_created} compute_candidates={compute} native_binding_deferred={deferred_native_bindings} graphics_shader_artifacts={graphics}; admitted native compute retained; graphics-library capability/correctness gate reported separately, source artifacts are NOT whole-world native graphics readiness; actual complete captured PSOs prepare next",
            stats.completed, stats.total
        );
        Ok(())
    }
}
