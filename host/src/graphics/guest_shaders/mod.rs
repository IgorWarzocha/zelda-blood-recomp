//! Program installation retains original Ampere source independently of the
//! guest program wrapper. Queue state and compiled products use these owners.
mod banks;
mod cold_startup;
mod descriptors;
mod graphics;
mod pools;
mod program;
mod resident;
mod roots;
mod sampler;
mod scene;
mod stages;
mod startup;
mod startup_graphics;
mod startup_work;

use super::native_backend::{Call, GuestDevice};
use super::{BootFault, fault};
use shader::native as n;
use std::{collections::HashMap, path::Path, sync::Arc};

pub(super) use banks::{Banks, Bindings, Launch, Range};
pub(crate) use cold_startup::startup_shader_worker;
pub(super) use graphics::GraphicsInterface;
pub(super) use program::Program;
pub(super) use resident::StagePacket;
pub(super) use sampler::{invoke as invoke_sampler, parameters as sampler_parameters};
pub(super) use scene::{SceneImage, ScenePatch, SceneSpan};
pub(super) use stages::{RootWords, StageRequest};
pub(super) use startup::{device_stage, stage_layout};
pub(super) use startup_graphics::GraphicsStartupProduct;
pub(super) use startup_work::startup_workers;

#[derive(Default)]
pub(crate) struct State {
    programs: HashMap<u64, Arc<Program>>,
    compilation: Compilation,
    recipes: stages::Cache,
    stable: resident::StableCache,
    mesh_pairs: HashMap<([u8; 32], [u8; 32]), Arc<n::Source>>,
}

#[derive(Default)]
struct Compilation {
    compiler: n::Compiler,
    products: HashMap<[u8; 32], Vec<Product>>,
    startup_compute: Vec<Arc<n::Artifact>>,
    startup_graphics: std::collections::VecDeque<Arc<n::Artifact>>,
    startup_graphics_checked: std::collections::HashSet<[u8; 32]>,
}

struct Product {
    specialization: n::Specialization,
    artifact: std::sync::Weak<n::Artifact>,
    from_startup: bool,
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
        self.stable
            .compute_pipeline(device, &stage.artifact, &stage.layout, stage.stage())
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
        for product in products
            .iter_mut()
            .filter(|product| product.specialization == *specialization)
        {
            if let Some(hit) = product.artifact.upgrade() {
                if std::mem::take(&mut product.from_startup) {
                    self.compiler
                        .remember_live_request(source, specialization)
                        .map_err(fault)?;
                    eprintln!(
                        "native.startup shader consumed source={} artifact={} stage={:?}",
                        startup::hex(identity),
                        startup::hex(hit.fingerprint),
                        hit.stage
                    );
                }
                return Ok(hit);
            }
        }
        if specialization.runtime_image_directory()
            && let Some(hit) = products.iter().find_map(|p| {
                p.specialization
                    .same_executable(specialization)
                    .then(|| p.artifact.upgrade())
                    .flatten()
            })
        {
            // A new live material still needs its exact offline pipeline link;
            // only the proven executable, not its descriptor layout, is shared.
            self.compiler
                .remember_live_request(source, specialization)
                .map_err(fault)?;
            products.push(Product {
                specialization: specialization.clone(),
                artifact: Arc::downgrade(&hit),
                from_startup: false,
            });
            return Ok(hit);
        }
        if source.info().map_err(fault)?.stage == n::Stage::Compute {
            self.compiler.remember(source).map_err(fault)?;
            if let Some(root) = self.compiler.source_directory() {
                shader::compute_requests::record(root, identity, specialization).map_err(fault)?;
            }
        }
        let artifact = self
            .compiler
            .compile(source, specialization)
            .map_err(|error| fault(format!("native Ampere source={identity:02x?}: {error}")))?;
        graphics::qualify(&artifact, device)?;
        products.push(Product {
            specialization: specialization.clone(),
            artifact: Arc::downgrade(&artifact),
            from_startup: false,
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
