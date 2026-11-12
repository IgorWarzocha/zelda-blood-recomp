//! Prepare original archive sources without a mandatory Maxwell round trip.
use super::{Error, Executor, native_shader};
use shader::native as n;
use std::{collections::HashSet, path::Path};

mod sources;
mod variants;

struct ComputeVariant {
    artifact: std::sync::Arc<n::Artifact>,
    declarations: Vec<vk::graphics::DescriptorBinding>,
}

impl Executor {
    pub(super) fn prepare_archive_native(&mut self, root: &Path) -> Result<(), Error> {
        let inventory = shader::archive::SourceInventory::load_native(root)
            .map_err(|error| Error::Unsupported(format!("native source inventory: {error:?}")))?;
        let unique: HashSet<_> = inventory
            .programs
            .iter()
            .flat_map(|program| program.stages.iter().map(|stage| stage.source))
            .collect();
        let mut digests: Vec<_> = unique.into_iter().collect();
        digests.sort_unstable();
        let total = digests.len();
        let caps = self.gpu.native_capabilities();
        let compiler = self.native_compiler.fork_worker();
        let sources = sources::compile(root, &digests, caps, compiler, |done, total| {
            self.preparation_progress("AMPERE SOURCES", done, total)
        })?;
        for compiler in sources.compilers {
            self.native_compiler
                .merge_prepared(compiler)
                .map_err(|error| {
                    Error::Unsupported(format!("native prepared compiler handoff: {error}"))
                })?;
        }
        let mut variants: Vec<_> = sources
            .artifacts
            .into_iter()
            .map(|artifact| ComputeVariant {
                artifact,
                declarations: Vec::new(),
            })
            .collect();
        variants.extend(self.compile_native_compute_recipes(root)?);
        let compiled = self.install_native_compute_variants(variants)?;
        eprintln!(
            "nvn: original Ampere archive preparation sources={total} native_compute_pipelines={compiled} live_typed_specializations={} compiler_coverage_missing={}; source inventory is not whole-game pipeline or gameplay acceptance; no mandatory Eglantine/Maxwell startup",
            sources.typed, sources.unavailable
        );
        Ok(())
    }

    pub(super) fn prepare_known_native_compute(&mut self, root: &Path) -> Result<(), Error> {
        let variants = self.compile_native_compute_recipes(root)?;
        self.install_native_compute_variants(variants)?;
        Ok(())
    }

    fn install_native_compute_variants(
        &mut self,
        variants: Vec<ComputeVariant>,
    ) -> Result<usize, Error> {
        let options = vk::NativePipelineOptions {
            subgroup32: self.gpu.native_capabilities().subgroup32_stages
                & vk::graphics::api::ShaderStageFlags::COMPUTE,
            ..Default::default()
        };
        let mut unique = HashSet::new();
        let mut pending = std::collections::HashMap::new();
        let mut artifacts = Vec::new();
        for variant in variants {
            let key = native_shader::compute::key(&variant.artifact, &variant.declarations);
            if self.native_pipelines.contains_key(&key) || !unique.insert(key.clone()) {
                continue;
            }
            let id = self.id()?;
            pending.insert(id, key);
            artifacts.push((id, variant));
        }
        // Retain immutable artifacts for one joined batch. Tiny batches would
        // repeatedly snapshot and merge the large persistent driver cache.
        let jobs: Vec<_> = artifacts
            .iter()
            .map(|(id, variant)| vk::NativeComputePreparation {
                id: *id,
                spirv: &variant.artifact.spirv,
                bindings: &variant.declarations,
                options,
            })
            .collect();
        let mut progress_error = None;
        let mut compiled = 0;
        let screen = &mut self.preparation;
        let pipelines = &mut self.native_pipelines;
        let counts = &mut self.native_pipeline_counts;
        let result = self
            .gpu
            .install_native_compute_preparation(&jobs, |gpu, id, ready, total| {
                let Some(key) = pending.remove(&id) else {
                    progress_error = Some(Error::Argument.context("native preparation result ID"));
                    return false;
                };
                pipelines.insert(key, id);
                counts[0] += 1;
                compiled += 1;
                if let Some(screen) = screen.as_mut() {
                    if let Err(error) = screen.show(gpu, "AMPERE PIPELINES", ready, total) {
                        progress_error = Some(error);
                        return false;
                    }
                }
                true
            });
        if let Some(error) = progress_error {
            return Err(error);
        }
        result.map_err(Error::Renderer)?;
        if !pending.is_empty() {
            return Err(Error::Argument.context("native pipeline batch joined before installation"));
        }
        Ok(compiled)
    }
}
