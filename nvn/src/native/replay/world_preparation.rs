//! Prepare original archive sources and retained typed native requests.
use super::{Error, Executor, native_shader, preparation};
use shader::native as n;
use std::{collections::HashSet, path::Path};

mod cpu;
mod graphics;
mod install;
mod isolated;
mod programs;
pub(super) mod remote;
mod sources;
mod startup_plan;
mod target;
mod variants;
mod work;
pub(in crate::native) use programs::ProgramPreparation;
pub(super) use programs::ProgramPreparationService;
pub(super) use startup_plan::Plan;
use work::work_identity;

#[derive(Debug)]
pub enum NativePreparationScope {
    Known {
        recipe_files: Vec<std::path::PathBuf>,
    },
    Archive,
    PreparedArchive {
        recipe_files: Vec<std::path::PathBuf>,
        graphics_keys: Vec<[u8; 32]>,
    },
}

impl NativePreparationScope {
    pub fn is_archive(&self) -> bool {
        matches!(self, Self::Archive | Self::PreparedArchive { .. })
    }

    fn digests(&self, root: &Path) -> Result<Vec<[u8; 32]>, Error> {
        match self {
            Self::Known { .. } => Ok(Vec::new()),
            Self::Archive | Self::PreparedArchive { .. } => archive_digests(root),
        }
    }
}

pub use cpu::{CpuPreparationReport, prepare_native_cpu, stream_native_cpu};
pub use isolated::native_preparation_worker;
pub(in crate::native::replay) use isolated::{
    LiveCompiler, LiveProduct, compile_anticipated, compile_live, live_compilation_is_local,
};
pub use target::CpuPreparationTarget;

struct ComputeVariant {
    source: [u8; 32],
    artifact: std::sync::Arc<n::Artifact>,
    declarations: Vec<vk::graphics::DescriptorBinding>,
}

impl Executor {
    pub(super) fn prepare_known_native_compute(
        &mut self,
        root: &Path,
        remote: Option<remote::Session>,
    ) -> Result<(), Error> {
        self.prepare_native_inputs(root, &[], remote)
    }

    fn prepare_native_inputs(
        &mut self,
        root: &Path,
        digests: &[[u8; 32]],
        remote: Option<remote::Session>,
    ) -> Result<(), Error> {
        let graphics = graphics::Session::begin(self, root)?;
        self.prepare_native_compute_inputs(root, digests, remote, graphics.progress())?;
        graphics.finish(self)?;
        self.prepare_retained_graphics(root)
    }

    fn prepare_native_compute_inputs(
        &mut self,
        root: &Path,
        digests: &[[u8; 32]],
        remote: Option<remote::Session>,
        dependency: std::sync::Arc<preparation::jobs::Jobs>,
    ) -> Result<(), Error> {
        let recipes = self.native_compute_recipes.take_pending();
        if let Some(remote) = remote {
            return remote.consume(self, root, digests, &recipes, dependency);
        }
        let target = CpuPreparationTarget::from(self.gpu.native_capabilities());
        let compiler = self.native_compiler.fork_worker();
        let fault_source = self.native_fault_source;
        let mut driver = install::Session::begin(self, dependency)?;
        let sources = sources::compile(
            root,
            digests,
            &recipes,
            target,
            fault_source,
            compiler,
            |event| match event {
                sources::Event::Variant { variant, .. } => driver.submit(self, variant),
                sources::Event::Typed { .. } | sources::Event::Unavailable { .. } => Ok(()),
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
            "nvn: original Ampere archive preparation sources={} native_compute_pipelines={compiled} live_typed_specializations={} compiler_coverage_missing={}; source inventory is not whole-game pipeline or gameplay acceptance",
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
