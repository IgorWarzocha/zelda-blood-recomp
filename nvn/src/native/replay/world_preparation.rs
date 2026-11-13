//! Prepare original archive sources without a mandatory Maxwell round trip.
use super::{Error, Executor, native_shader};
use shader::native as n;
use std::{collections::HashSet, path::Path};

mod cpu;
mod install;
mod sources;
mod target;
mod variants;

pub use cpu::{CpuPreparationReport, prepare_native_cpu};
pub use target::CpuPreparationTarget;

struct ComputeVariant {
    source: [u8; 32],
    artifact: std::sync::Arc<n::Artifact>,
    declarations: Vec<vk::graphics::DescriptorBinding>,
}

impl Executor {
    pub(super) fn prepare_archive_native(&mut self, root: &Path) -> Result<(), Error> {
        let digests = archive_digests(root)?;
        self.prepare_native_inputs(root, &digests)
    }

    pub(super) fn prepare_known_native_compute(&mut self, root: &Path) -> Result<(), Error> {
        self.prepare_native_inputs(root, &[])
    }

    fn prepare_native_inputs(&mut self, root: &Path, digests: &[[u8; 32]]) -> Result<(), Error> {
        let recipes = self.native_compute_recipes.take_pending();
        let target = CpuPreparationTarget::from(self.gpu.native_capabilities());
        let compiler = self.native_compiler.fork_worker();
        let fault_source = self.native_fault_source;
        let mut driver = install::Session::begin(self)?;
        let sources = sources::compile(
            root,
            digests,
            &recipes,
            target,
            fault_source,
            compiler,
            |event| match event {
                sources::Event::Variant(variant) => driver.submit(self, variant),
                sources::Event::Progress(snapshot) => {
                    driver.poll(self)?;
                    self.source_preparation_progress(snapshot)
                }
            },
        )?;
        for compiler in sources.compilers {
            self.native_compiler
                .merge_prepared(compiler)
                .map_err(|error| {
                    Error::Unsupported(format!("native prepared compiler handoff: {error}"))
                })?;
            driver.poll(self)?;
        }
        let compiled = driver.finish(self)?;
        eprintln!(
            "nvn: original Ampere archive preparation sources={} native_compute_pipelines={compiled} live_typed_specializations={} compiler_coverage_missing={}; source inventory is not whole-game pipeline or gameplay acceptance; no mandatory Eglantine/Maxwell startup",
            digests.len(),
            sources.typed,
            sources.unavailable
        );
        Ok(())
    }
}

fn archive_digests(root: &Path) -> Result<Vec<[u8; 32]>, Error> {
    let inventory = shader::archive::SourceInventory::load_native(root)
        .map_err(|error| Error::Unsupported(format!("native source inventory: {error:?}")))?;
    let unique: HashSet<_> = inventory
        .programs
        .iter()
        .flat_map(|program| program.stages.iter().map(|stage| stage.source))
        .collect();
    let mut digests: Vec<_> = unique.into_iter().collect();
    digests.sort_unstable();
    Ok(digests)
}
