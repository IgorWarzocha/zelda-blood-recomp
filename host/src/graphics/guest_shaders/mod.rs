//! Program installation retains original Ampere source independently of the
//! guest program wrapper. Queue state and compiled products use these owners.
mod banks;
mod cold_startup;
mod descriptors;
mod footprint;
mod graphics;
mod packets;
mod pools;
mod program;
mod resident;
mod roots;
mod sampler;
mod scene;
mod stages;
mod startup;
mod startup_graphics;
mod startup_inventory;
mod startup_work;

use super::native_backend::{Call, GuestDevice};
use super::{BootFault, fault};
use shader::native as n;
use std::{collections::HashMap, path::Path, sync::Arc};

pub(super) use banks::{Banks, BindingRead, BindingWrites, Bindings, Launch, Range};
pub(crate) use cold_startup::startup_shader_worker;
pub(super) use graphics::GraphicsInterface;
pub(super) use packets::scene_boundary;
pub(super) use program::Program;
pub(super) use resident::StagePacket;
pub(super) use sampler::{invoke as invoke_sampler, parameters as sampler_parameters};
pub(super) use scene::{SceneImage, ScenePatch, SceneSpan};
pub(super) use stages::{
    Captured, PlanningRequest, Plans, RootWords, StageInvocation, StageInvocationRequest,
    StagePackets, StageProcedure, StageProcedures, StageRequest, StageSite, StageTemplate,
};
pub(super) use startup::{device_stage, stage_layout};
pub(super) use startup_graphics::GraphicsStartupProduct;
pub(super) use startup_work::startup_workers;

#[derive(Default)]
pub(crate) struct State {
    programs: HashMap<u64, Arc<Program>>,
    compilation: Compilation,
    preparation_priority: Option<startup_inventory::Demand>,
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
    startup_inventory: Option<startup_inventory::Inventory>,
    material_link_hits: u64,
    material_link_builds: u64,
}

struct Product {
    specialization: n::Specialization,
    artifact: std::sync::Weak<n::Artifact>,
    artifact_use: Option<n::ArtifactUse>,
    link: Option<Arc<StageLink>>,
    from_startup: bool,
}

/// Exact live descriptor ABI and inventory link, independent of the material
/// rows, root address, and borrowed native pipeline.
struct StageLink {
    layout: nvn::DescriptorLayout,
    graphics_request: Option<[u8; 32]>,
    runtime_directory: bool,
    rate_selector: nvn::graphics::rate_palette::Selector,
}

impl StageLink {
    fn new(
        identity: [u8; 32],
        artifact: &n::Artifact,
        specialization: &n::Specialization,
    ) -> Arc<Self> {
        let selector = if artifact.interface.writes_shading_rate {
            nvn::graphics::rate_palette::selector_words(&artifact.spirv)
        } else {
            nvn::graphics::rate_palette::Selector::DefaultZero
        };
        Self::with_selector(identity, artifact.stage, specialization, selector)
    }

    fn with_selector(
        identity: [u8; 32],
        stage: n::Stage,
        specialization: &n::Specialization,
        rate_selector: nvn::graphics::rate_palette::Selector,
    ) -> Arc<Self> {
        Arc::new(Self {
            layout: stage_layout(stage, specialization),
            graphics_request: (stage != n::Stage::Compute && !specialization.fault_capture)
                .then(|| n::GraphicsRequest::key(identity, specialization)),
            runtime_directory: specialization.runtime_image_directory(),
            rate_selector,
        })
    }
}

impl State {
    pub(in crate::graphics) fn take_preparation(&mut self) -> Self {
        // SDK source installation keeps its original book. Only the serial
        // preparation actor consumes and mutates these compiled products.
        let programs = std::mem::take(&mut self.programs);
        let preparation = std::mem::take(self);
        self.programs = programs;
        preparation
    }

    pub(in crate::graphics) fn begin_preparation(&mut self) -> Result<(), BootFault> {
        if self.preparation_priority.is_some() {
            return Err(fault("overlapping preparation actor demand"));
        }
        self.preparation_priority = self
            .compilation
            .startup_inventory
            .as_ref()
            .map(|inventory| inventory.demand(None).map(|(priority, _)| priority))
            .transpose()?;
        Ok(())
    }

    pub(in crate::graphics) fn end_preparation(&mut self) {
        drop(self.preparation_priority.take());
    }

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

    pub(super) fn compute_pipeline(
        &mut self,
        device: &super::native_backend::Preparation,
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
    ) -> Result<(Arc<n::Artifact>, Arc<StageLink>, Option<n::ArtifactUse>), BootFault> {
        let identity = source.identity();
        if let Some(hit) = self.cached(source, specialization)? {
            return Ok(hit);
        }
        let stage = source.info().map_err(fault)?.stage;
        let (_priority, prepared) = match &self.startup_inventory {
            Some(inventory) => {
                let key = (stage != n::Stage::Compute)
                    .then(|| n::GraphicsRequest::key(identity, specialization));
                let (priority, prepared) = inventory.demand(key)?;
                (Some(priority), prepared)
            }
            None => (None, None),
        };
        if let Some(prepared) = prepared {
            self.install_startup(prepared.source, prepared.spec, prepared.artifact);
            if let Some(hit) = self.cached(source, specialization)? {
                return Ok(hit);
            }
        }
        if stage == n::Stage::Compute {
            self.compiler.remember(source).map_err(fault)?;
            if let Some(root) = self.compiler.source_directory() {
                shader::compute_requests::record(root, identity, specialization).map_err(fault)?;
            }
        }
        let (artifact_use, artifact) = self
            .compiler
            .compile_live(source, specialization)
            .map_err(|error| fault(format!("native Ampere source={identity:02x?}: {error}")))?;
        graphics::qualify(&artifact, device)?;
        let link = StageLink::new(identity, &artifact, specialization);
        self.products.entry(identity).or_default().push(Product {
            specialization: specialization.clone(),
            artifact: Arc::downgrade(&artifact),
            artifact_use: Some(artifact_use),
            link: Some(link.clone()),
            from_startup: false,
        });
        Ok((artifact, link, Some(artifact_use)))
    }

    fn cached(
        &mut self,
        source: &n::Source,
        specialization: &n::Specialization,
    ) -> Result<Option<(Arc<n::Artifact>, Arc<StageLink>, Option<n::ArtifactUse>)>, BootFault> {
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
                if let Some(receipt) = product.artifact_use {
                    self.compiler.touch_artifact(receipt, &hit);
                }
                let link = product
                    .link
                    .get_or_insert_with(|| StageLink::new(identity, &hit, specialization))
                    .clone();
                return Ok(Some((hit, link, product.artifact_use)));
            }
        }
        if specialization.runtime_image_directory()
            && let Some((hit, artifact_use, selector)) = products.iter_mut().find_map(|p| {
                if !p.specialization.same_executable(specialization) {
                    return None;
                }
                let artifact = p.artifact.upgrade()?;
                let link = p
                    .link
                    .get_or_insert_with(|| StageLink::new(identity, &artifact, &p.specialization));
                Some((artifact, p.artifact_use, link.rate_selector))
            })
        {
            // A new live material still needs its exact offline pipeline link;
            // only the proven executable, not its descriptor layout, is shared.
            self.compiler
                .remember_live_request(source, specialization)
                .map_err(fault)?;
            if let Some(receipt) = artifact_use {
                self.compiler.touch_artifact(receipt, &hit);
            }
            // The original executable already owns the output proof. A new
            // material schema needs its own layout, not another SPIR-V walk.
            let link = StageLink::with_selector(identity, hit.stage, specialization, selector);
            products.push(Product {
                specialization: specialization.clone(),
                artifact: Arc::downgrade(&hit),
                artifact_use,
                link: Some(link.clone()),
                from_startup: false,
            });
            return Ok(Some((hit, link, artifact_use)));
        }
        Ok(None)
    }
}

pub(super) fn invoke(
    guest: &mut GuestDevice,
    call: &mut Call<'_>,
    name: &str,
) -> Result<bool, BootFault> {
    program::invoke(&mut guest.shaders, call, name)
}
