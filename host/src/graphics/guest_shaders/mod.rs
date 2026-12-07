//! Program installation retains original Ampere source independently of the
//! guest program wrapper. Queue state and compiled products use these owners.
mod artifact_flights;
mod banks;
mod cold_startup;
mod compilation;
mod descriptors;
mod graphics;
mod pools;
mod prediction;
mod program;
mod resident;
mod roots;
mod sampler;
mod scene;
mod stages;
mod startup;
mod startup_graphics;
mod startup_work {
    //! Sequential startup phases share one desktop CPU budget. Each phase lends
    //! bounded immutable work to a pool while its owner services progress.
    use super::{BootFault, cold_startup::CancelOnDrop, fault};
    use std::{
        sync::{
            atomic::{AtomicBool, AtomicUsize, Ordering},
            mpsc,
        },
        time::Duration,
    };

    pub(in crate::graphics) fn startup_workers(jobs: usize) -> usize {
        jobs.min(std::thread::available_parallelism().map_or_else(
            |error| {
                eprintln!("native.startup CPU quota unavailable ({error}); using one worker");
                1
            },
            usize::from,
        ))
    }

    pub(in crate::graphics) fn drive_startup<I: Sync, T: Send, R: Send>(
        jobs: &[I],
        mut fork: impl FnMut() -> T,
        work: impl Fn(&mut T, &I, &AtomicBool) -> R + Sync,
        mut consume: impl FnMut(Option<(usize, R)>) -> Result<(), BootFault>,
    ) -> Result<(), BootFault> {
        let workers = startup_workers(jobs.len());
        let cancel = AtomicBool::new(false);
        let next = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            let (out, results) = mpsc::sync_channel(workers);
            let _cancel = CancelOnDrop(&cancel);
            for _ in 0..workers {
                let out = out.clone();
                let (cancel, next, work) = (&cancel, &next, &work);
                let mut worker = fork();
                scope.spawn(move || {
                    while !cancel.load(Ordering::Acquire) {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let Some(job) = jobs.get(index) else { break };
                        if out.send((index, work(&mut worker, job, cancel))).is_err() {
                            break;
                        }
                    }
                });
            }
            drop(out);
            let mut received = 0;
            while received < jobs.len() {
                match results.recv_timeout(Duration::from_millis(75)) {
                    Ok(result) => {
                        received += 1;
                        consume(Some(result))?;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => consume(None)?,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        return Err(fault("native startup workers stopped before finishing"));
                    }
                }
            }
            Ok(())
        })
    }
}
use super::native_backend::{Call, GuestDevice};
use super::{BootFault, fault};
use shader::native as n;
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Mutex, RwLock, atomic::AtomicU64},
};

use banks::Banks;
pub(super) use banks::{
    BindingRead, BindingTable, Bindings, DeferredHandles, Launch, Range, TableSources,
};
pub(crate) use cold_startup::startup_shader_worker;
pub(super) use graphics::GraphicsInterface;
pub(in crate::graphics) use prediction::Nomination as ShaderLead;
pub(super) use program::Program;
pub(super) use resident::StagePacket;
pub(super) use sampler::{invoke as invoke_sampler, parameters as sampler_parameters};
pub(super) use scene::scene_boundary;
pub(super) use scene::{SceneCompaction, SceneDirectPool, SceneImage, ScenePatch};
pub(super) use stages::{
    RootWords, StageInvocation, StageInvocationRequest, StagePackets, StageProcedure,
    StageProcedures, StageSite, StageTemplate,
};
pub(super) use startup::{archive_target, device_stage, hex, stage_layout};
pub(super) use startup_graphics::{GraphicsStartupProduct, GraphicsStartupWorker};
pub(super) use startup_work::{drive_startup, startup_workers};

pub(in crate::graphics) type SharedPrograms =
    Arc<RwLock<platform::fast_hash::FastHashMap<u64, Arc<Program>>>>;

pub(in crate::graphics) fn lookup_program(
    programs: &SharedPrograms,
    address: u64,
) -> Result<Arc<Program>, BootFault> {
    programs
        .read()
        .unwrap()
        .get(&address)
        .cloned()
        .ok_or_else(|| fault(format!("uninstalled NVN program {address:#x}")))
}

#[derive(Default)]
pub(crate) struct State {
    programs: SharedPrograms,
    compilation: Mutex<Compilation>,
    artifact_touch_epoch: AtomicU64,
    recipes: stages::Cache,
    stable: resident::StableCache,
    mesh_pairs: RwLock<HashMap<([u8; 32], [u8; 32]), Arc<n::Source>>>,
    shader_lead: prediction::Nomination,
}

#[derive(Default)]
struct Compilation {
    compiler: n::Compiler,
    products: HashMap<[u8; 32], Vec<Product>>,
    startup_compute: startup::ComputeProducts,
    startup_graphics: std::collections::VecDeque<Arc<n::Artifact>>,
    flights: Arc<artifact_flights::Flights>,
    workers: Option<artifact_flights::Workers>,
    lead: Option<prediction::Worker>,
    cancelled: Arc<n::OptimizerCancellation>,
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
    graphics_request: Option<GraphicsRequestLink>,
    runtime_directory: bool,
    rate_selector: nvn::graphics::rate_palette::Selector,
}

#[derive(Clone)]
pub(crate) enum GraphicsRequestLink {
    Recorded([u8; 32]),
    Deferred(Arc<n::GraphicsDeclaration>),
}

impl GraphicsRequestLink {
    pub(crate) fn publish(&self, root: &Path) -> Result<[u8; 32], BootFault> {
        match self {
            Self::Recorded(key) => Ok(*key),
            Self::Deferred(request) => request.publish(root).map_err(fault),
        }
    }
}

impl StageLink {
    fn new(
        identity: [u8; 32],
        artifact: &n::Artifact,
        specialization: &n::Specialization,
        observed: Option<[u8; 32]>,
    ) -> Arc<Self> {
        Self::with_selector(
            identity,
            artifact.stage,
            specialization,
            rate_selector(artifact),
            observed,
        )
    }

    fn with_selector(
        identity: [u8; 32],
        stage: n::Stage,
        specialization: &n::Specialization,
        rate_selector: nvn::graphics::rate_palette::Selector,
        observed: Option<[u8; 32]>,
    ) -> Arc<Self> {
        Arc::new(Self {
            layout: stage_layout(stage, specialization),
            graphics_request: (stage != n::Stage::Compute && !specialization.fault_capture).then(
                || match observed {
                    Some(key) => GraphicsRequestLink::Recorded(key),
                    None => GraphicsRequestLink::Deferred(Arc::new(n::GraphicsDeclaration::new(
                        identity,
                        specialization,
                    ))),
                },
            ),
            runtime_directory: specialization.runtime_image_directory(),
            rate_selector,
        })
    }
}

fn rate_selector(artifact: &n::Artifact) -> nvn::graphics::rate_palette::Selector {
    if artifact.interface.writes_shading_rate {
        nvn::graphics::rate_palette::selector_words(&artifact.spirv)
    } else {
        nvn::graphics::rate_palette::Selector::DefaultZero
    }
}

impl State {
    /// Stop admission without joining under the preparation or SDK owner.
    /// Normal destruction joins active compiler owners after borrowers retire.
    pub(in crate::graphics) fn cancel_compilation(&self) {
        let compilation = self.compilation.lock().unwrap_or_else(|e| e.into_inner());
        compilation.cancelled.stop();
        if let Some(workers) = &compilation.workers {
            workers.cancel();
        }
        if let Some(lead) = &compilation.lead {
            lead.close();
        }
    }

    pub(in crate::graphics) fn take_preparation(&mut self) -> Self {
        // SDK source installation keeps its original book. Only the preparation
        // actor consumes and shares these compiled products.
        let programs = std::mem::take(&mut self.programs);
        let preparation = std::mem::take(self);
        self.programs = programs;
        self.shader_lead = preparation.shader_lead.clone();
        preparation
    }

    pub(crate) fn set_directory(&mut self, directory: &Path) {
        self.compilation
            .get_mut()
            .unwrap()
            .compiler
            .set_directory(directory);
    }

    pub(in crate::graphics) fn shader_lead(&self) -> ShaderLead {
        self.shader_lead.clone()
    }

    pub(in crate::graphics) fn shared_programs(&self) -> SharedPrograms {
        self.programs.clone()
    }

    pub(super) fn program(&self, address: u64) -> Result<Arc<Program>, BootFault> {
        lookup_program(&self.programs, address)
    }

    pub(super) fn pair_mesh(
        &self,
        mesh: &Arc<n::Source>,
        task: Option<&Arc<n::Source>>,
    ) -> Arc<n::Source> {
        let Some(task) = task else {
            return Arc::clone(mesh);
        };
        let key = (mesh.identity(), task.identity());
        if let Some(hit) = self.mesh_pairs.read().unwrap().get(&key) {
            return hit.clone();
        }
        self.mesh_pairs
            .write()
            .unwrap()
            .entry(key)
            .or_insert_with(|| n::Source::shared_pair(mesh, Arc::clone(task)))
            .clone()
    }

    pub(super) fn compute_pipeline(
        &self,
        device: &super::native_backend::Preparation,
        stage: &StagePacket,
    ) -> Result<nvn::Pipeline, BootFault> {
        self.stable
            .compute_pipeline(device, &stage.artifact, &stage.layout, stage.stage())
    }
}

impl Compilation {
    fn cached(
        &mut self,
        source: &n::Source,
        specialization: &n::Specialization,
    ) -> Result<Option<(Arc<n::Artifact>, Arc<StageLink>, Option<n::ArtifactUse>)>, BootFault> {
        let identity = source.identity();
        self.startup_compute.sources.observe(source);
        let products = self.products.entry(identity).or_default();
        products.retain(|product| product.artifact.strong_count() != 0);
        for product in products
            .iter_mut()
            .filter(|product| product.specialization == *specialization)
        {
            if let Some(hit) = product.artifact.upgrade() {
                if std::mem::take(&mut product.from_startup) {
                    let observed = self
                        .compiler
                        .remember_live_request(source, specialization)
                        .map_err(fault)?;
                    product.link = Some(StageLink::new(identity, &hit, specialization, observed));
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
                    .get_or_insert_with(|| StageLink::new(identity, &hit, specialization, None))
                    .clone();
                return Ok(Some((hit, link, product.artifact_use)));
            }
        }
        if specialization.runtime_image_directory()
            && let Some((hit, artifact_use, selector, existing_link)) =
                products.iter_mut().find_map(|p| {
                    if !p.specialization.same_executable(specialization) {
                        return None;
                    }
                    let artifact = p.artifact.upgrade()?;
                    let link = p
                        .link
                        .get_or_insert_with(|| {
                            StageLink::new(identity, &artifact, &p.specialization, None)
                        })
                        .clone();
                    Some((artifact, p.artifact_use, link.rate_selector, link))
                })
        {
            if let Some(receipt) = artifact_use {
                self.compiler.touch_artifact(receipt, &hit);
            }
            let target_layout = stage_layout(hit.stage, specialization);
            if existing_link.layout == target_layout {
                return Ok(Some((hit, existing_link, artifact_use)));
            }
            if let Some(reused) = products.iter().find_map(|p| {
                let link = p.link.as_ref()?;
                (link.layout == target_layout).then(|| link.clone())
            }) {
                return Ok(Some((hit, reused, artifact_use)));
            }
            // Same executable; a layout alias only needs disk evidence if a
            // new driver recipe actually consumes it.
            let link =
                StageLink::with_selector(identity, hit.stage, specialization, selector, None);
            if products.len() >= 16 {
                products.remove(1);
            }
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
