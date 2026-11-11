//! Prepare original archive sources without a mandatory Maxwell round trip.
use super::{Error, Executor, native_shader};
use shader::native as n;
use std::{collections::HashSet, path::Path};

impl Executor {
    pub(super) fn prepare_archive_native(&mut self, root: &Path) -> Result<(), Error> {
        let inventory = shader::archive::SourceInventory::load_native(root)
            .map_err(|error| Error::Unsupported(format!("native source inventory: {error:?}")))?;
        let unique: HashSet<_> = inventory
            .programs
            .iter()
            .flat_map(|program| program.stages.iter().map(|stage| stage.source))
            .collect();
        let total = unique.len();
        let caps = self.gpu.native_capabilities();
        let mut compiled = 0usize;
        let mut runtime_typed = 0usize;
        let mut unavailable = 0usize;
        for (index, digest) in unique.into_iter().enumerate() {
            let source = n::Source::load_original(root, &digest)
                .map_err(|error| Error::Unsupported(format!("native original source: {error}")))?;
            let analysis = match source.analysis() {
                Ok(analysis) => analysis,
                Err(error) => {
                    unavailable += 1;
                    if unavailable <= 8 {
                        eprintln!(
                            "nvn: native archive source not yet executable digest={digest:02x?}: {error:?}; no legacy translation substituted"
                        );
                    }
                    continue;
                }
            };
            if analysis.program.stage != n::Stage::Compute || !analysis.images.is_empty() {
                runtime_typed += 1;
            } else {
                let options = vk::NativePipelineOptions {
                    subgroup32: caps.subgroup32_stages
                        & vk::graphics::api::ShaderStageFlags::COMPUTE,
                    patch_control_points: 0,
                    ..Default::default()
                };
                let spec = n::Specialization {
                    cooperative_matrix: caps.cooperative_matrix,
                    subgroup_size: if !options.subgroup32.is_empty() {
                        32
                    } else {
                        caps.subgroup_size
                    },
                    ..Default::default()
                };
                match self.native_compiler.compile(&source, &spec) {
                    Ok(artifact) => {
                        let key = native_shader::compute::key(&artifact, &[]);
                        if !self.native_pipelines.contains_key(&key) {
                            let id = self.id()?;
                            self.gpu
                                .install_native_compute(id, &artifact.spirv, &[], options)
                                .map_err(Error::Renderer)?;
                            self.native_pipelines.insert(key, id);
                            self.native_pipeline_counts[0] += 1;
                            compiled += 1;
                        }
                    }
                    Err(n::CompileFailure::SourcePersistence(error)) => {
                        return Err(Error::Unsupported(format!(
                            "native original source persistence: {error}"
                        )));
                    }
                    Err(n::CompileFailure::Shader(error)) => {
                        unavailable += 1;
                        if unavailable <= 8 {
                            eprintln!(
                                "nvn: native archive compiler coverage missing digest={digest:02x?}: {error:?}; live use remains an explicit error"
                            );
                        }
                    }
                }
            }
            if index % 128 == 0 || index + 1 == total {
                self.preparation_progress("ORIGINAL AMPERE", index + 1, total)?;
            }
        }
        eprintln!(
            "nvn: original Ampere archive preparation sources={total} native_compute_pipelines={compiled} live_typed_specializations={runtime_typed} compiler_coverage_missing={unavailable}; source inventory is not whole-game pipeline or gameplay acceptance; no mandatory Eglantine/Maxwell startup"
        );
        Ok(())
    }
}
