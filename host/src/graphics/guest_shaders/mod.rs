//! Program installation retains original Ampere source independently of the
//! guest program wrapper. Queue state and compiled products use these owners.
mod banks;
mod descriptors;
mod graphics;
mod pools;
mod program;
mod resident;
mod roots;
mod sampler;
mod scene;
mod stages;

use super::native_backend::{Call, GuestDevice};
use super::{BootFault, fault};
use shader::native as n;
use std::{collections::HashMap, path::Path, sync::Arc};

pub(super) use banks::{Banks, Bindings, Launch, Range};
pub(super) use graphics::GraphicsInterface;
pub(super) use program::Program;
pub(super) use resident::StagePacket;
pub(super) use sampler::{invoke as invoke_sampler, parameters as sampler_parameters};
pub(super) use scene::{SceneImage, ScenePatch, SceneSpan, SceneStage};
pub(super) use stages::{RootWords, StageRequest};

#[derive(Default)]
pub(crate) struct State {
    programs: HashMap<u64, Arc<Program>>,
    compilation: Compilation,
    recipes: stages::Cache<pools::CheckedView>,
    stable: resident::StableCache,
    mesh_pairs: HashMap<([u8; 32], [u8; 32]), Arc<n::Source>>,
}

#[derive(Default)]
struct Compilation {
    compiler: n::Compiler,
    products: HashMap<[u8; 32], Vec<Product>>,
}

struct Product {
    specialization: n::Specialization,
    artifact: std::sync::Weak<n::Artifact>,
}

impl State {
    pub(crate) fn set_directory(&mut self, directory: &Path) {
        self.compilation.compiler.set_directory(directory);
    }

    pub(super) fn program(&self, address: u64) -> Result<Arc<Program>, BootFault> {
        self.programs
            .get(&address)
            .cloned()
            .ok_or_else(|| fault(format!("uninstalled NVN program {address:#x}")))
    }

    pub(super) fn pair_mesh(
        &mut self,
        mesh: &Arc<n::Source>,
        task: Option<&Arc<n::Source>>,
    ) -> Arc<n::Source> {
        let Some(task) = task else {
            return Arc::clone(mesh);
        };
        self.mesh_pairs
            .entry((mesh.identity(), task.identity()))
            .or_insert_with(|| {
                n::Source::shared(mesh.control(), mesh.code(), Some(Arc::clone(task)))
            })
            .clone()
    }

    pub(super) fn prepare_packet(
        &mut self,
        device: &mut nvn::Device,
        resources: &super::guest_memory::Resources,
        request: StageRequest<'_>,
    ) -> Result<Arc<StagePacket>, BootFault> {
        let pools = pools::Pools::new(resources, request.textures, request.samplers);
        let recipe = self
            .recipes
            .prepare(&mut self.compilation, request, &pools, device.caps())?;
        recipe.packet(&mut self.stable, device)
    }

    pub(super) fn compute_pipeline(
        &mut self,
        device: &nvn::Device,
        stage: &StagePacket,
    ) -> Result<nvn::Pipeline, BootFault> {
        self.stable.compute_pipeline(device, stage)
    }
}

impl Compilation {
    fn compile(
        &mut self,
        source: &n::Source,
        specialization: &n::Specialization,
        device: &nvn::GpuCaps,
    ) -> Result<Arc<n::Artifact>, BootFault> {
        let identity = source.identity();
        let products = self.products.entry(identity).or_default();
        products.retain(|product| product.artifact.strong_count() != 0);
        if let Some(hit) = products.iter().find_map(|product| {
            (product.specialization == *specialization)
                .then(|| product.artifact.upgrade())
                .flatten()
        }) {
            return Ok(hit);
        }
        let artifact = self
            .compiler
            .compile(source, specialization)
            .map_err(|error| fault(format!("native Ampere source={identity:02x?}: {error}")))?;
        graphics::qualify(&artifact, device)?;
        products.push(Product {
            specialization: specialization.clone(),
            artifact: Arc::downgrade(&artifact),
        });
        Ok(artifact)
    }
}

pub(super) fn invoke(
    guest: &mut GuestDevice,
    call: &mut Call<'_>,
    name: &str,
) -> Result<bool, BootFault> {
    program::invoke(&mut guest.shaders, call, name)
}
