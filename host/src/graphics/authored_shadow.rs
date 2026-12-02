//! Join declarations selected by the original Model shadow pass to ordinary
//! live shader products. Stage readiness is not draw-key or PSO readiness.
use super::{
    BootFault, fault,
    guest_shaders::{self, GraphicsStartupProduct, drive_startup, hex},
    native_backend::GuestDevice,
    native_window::Screen,
};
use shader::{
    Stage,
    archive::{SourceInventory, SourceProgram, SourceStage},
};
use shader_prep::authored::MainStaticShadow;
use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    path::Path,
};

#[derive(Clone, Copy)]
enum Input<'a> {
    Indexed(&'a SourceStage),
    MeshTasks {
        task: &'a SourceStage,
        mesh: &'a SourceStage,
    },
}

struct Tuple<'a> {
    name: &'a str,
    input: Input<'a>,
    fragment: &'a SourceStage,
}

impl<'a> Tuple<'a> {
    fn from_program(program: &'a SourceProgram) -> Option<Self> {
        let (mut vertex, mut task, mut mesh, mut fragment) = (None, None, None, None);
        for stage in &program.stages {
            let slot = match stage.stage {
                Stage::Vertex => &mut vertex,
                Stage::Task => &mut task,
                Stage::Mesh => &mut mesh,
                Stage::Fragment => &mut fragment,
                _ => return None,
            };
            if slot.replace(stage).is_some() {
                return None;
            }
        }
        let input = match (vertex, task, mesh) {
            (Some(vertex), None, None) => Input::Indexed(vertex),
            (None, Some(task), Some(mesh)) => Input::MeshTasks { task, mesh },
            _ => return None,
        };
        Some(Self {
            name: &program.name,
            input,
            fragment: fragment?,
        })
    }
}

#[derive(Default)]
struct Roster<'a> {
    declarations: usize,
    rejected: usize,
    tuples: Vec<Tuple<'a>>,
}

impl<'a> Roster<'a> {
    fn from_programs(programs: impl IntoIterator<Item = &'a SourceProgram>) -> Self {
        let mut roster = Self::default();
        let mut seen = HashSet::new();
        for program in programs.into_iter().filter(|program| program.model_shadow) {
            roster.declarations += 1;
            let Some(tuple) = Tuple::from_program(program) else {
                roster.rejected += 1;
                continue;
            };
            let key = match tuple.input {
                Input::Indexed(vertex) => (vertex.source, None),
                Input::MeshTasks { task, mesh } => (mesh.source, Some(task.source)),
            };
            if seen.insert((key, tuple.fragment.source)) {
                roster.tuples.push(tuple);
            }
        }
        roster
    }

    fn len(&self) -> usize {
        self.tuples.len()
    }
}

enum PreparedInput<'a> {
    Indexed(&'a GraphicsStartupProduct),
    MeshTasks {
        task: &'a GraphicsStartupProduct,
        mesh: &'a GraphicsStartupProduct,
    },
}

#[derive(Default)]
struct StageCoverage {
    declarations: usize,
    rejected: usize,
    indexed_ready: usize,
    indexed_uncovered: usize,
    mesh_ready: usize,
    mesh_uncovered: usize,
}

pub(super) fn prepare_device(
    guest: &mut GuestDevice,
    root: &Path,
    target: &MainStaticShadow,
    screen: &mut Screen,
    verify: bool,
) -> Result<bool, BootFault> {
    let inventory = SourceInventory::load_native(root).map_err(|e| fault(e.0))?;
    let caps = guest.device.caps();
    let mut priming = guest
        .device
        .preparation()
        .graphics_priming()
        .map_err(fault)?;
    let (mut driver_ready, mut driver_failed) = (0, 0);
    let mut example_indexed = None;
    let coverage = prepare(
        &inventory.programs,
        &guest.shaders,
        caps,
        root,
        |done, total| screen.show(&mut guest.renderer, "Static depth shaders", done, total),
        |name, input, fragment| {
            match input {
                PreparedInput::Indexed(vertex) => {
                    example_indexed.get_or_insert(vertex.artifact.fingerprint);
                }
                PreparedInput::MeshTasks { task, mesh } => match guest
                    .commands
                    .prepare_authored_shadow(&mut priming, target, task, mesh, fragment, verify)
                {
                    Ok(()) => driver_ready += 1,
                    Err(error) => {
                        driver_failed += 1;
                        eprintln!(
                            "nvn.static_depth task_mesh driver uncovered name={name}: {error}"
                        );
                    }
                },
            }
            Ok(())
        },
    )?;
    if let Some(fingerprint) = example_indexed {
        eprintln!(
            "nvn.static_depth indexed driver uncovered={}: original physical fetch classes not qualified (example vertex={})",
            coverage.indexed_ready,
            hex(fingerprint),
        );
    }
    eprintln!(
        "nvn.static_depth declarations={} rejected={} indexed_stage_ready={} indexed_stage_uncovered={} task_mesh_stage_ready={} task_mesh_stage_uncovered={} task_mesh_driver_ready={driver_ready} task_mesh_driver_failed={driver_failed}",
        coverage.declarations,
        coverage.rejected,
        coverage.indexed_ready,
        coverage.indexed_uncovered,
        coverage.mesh_ready,
        coverage.mesh_uncovered,
    );
    Ok(driver_ready != 0
        && driver_failed == 0
        && coverage.rejected == 0
        && coverage.indexed_ready == 0
        && coverage.indexed_uncovered == 0
        && coverage.mesh_uncovered == 0)
}

/// Each canonical stage specialization is prepared at most once, under the
/// same bounded startup workers as other device stages. The driver owner
/// receives only whole tuples, in roster order.
fn prepare(
    programs: &[SourceProgram],
    shaders: &guest_shaders::State,
    caps: &nvn::GpuCaps,
    root: &Path,
    mut progress: impl FnMut(usize, usize) -> Result<(), BootFault>,
    mut visit: impl FnMut(&str, PreparedInput<'_>, &GraphicsStartupProduct) -> Result<(), BootFault>,
) -> Result<StageCoverage, BootFault> {
    let roster = Roster::from_programs(programs);
    if roster.declarations == 0 {
        return Err(fault("inventory contains no Model shadow declarations"));
    }
    let mut coverage = StageCoverage {
        declarations: roster.declarations,
        rejected: roster.rejected,
        ..Default::default()
    };
    let mut jobs = Vec::new();
    let mut seen = HashMap::new();
    let mut job = |stage: &SourceStage, task: Option<&SourceStage>| {
        let key = (stage.source, task.map(|task| task.source));
        match seen.entry(key) {
            Entry::Occupied(entry) => *entry.get(),
            Entry::Vacant(entry) => {
                let index = jobs.len();
                jobs.push((stage.clone(), task.cloned()));
                *entry.insert(index)
            }
        }
    };
    let tuples: Vec<_> = roster
        .tuples
        .iter()
        .filter_map(|tuple| {
            let input = match tuple.input {
                Input::Indexed(vertex) if caps.canonical_vertex_inputs() => {
                    StageJobs::Indexed(job(vertex, None))
                }
                Input::Indexed(_) => {
                    coverage.indexed_uncovered += 1;
                    return None;
                }
                Input::MeshTasks { task, mesh } if caps.task_shader && caps.mesh_shader => {
                    StageJobs::MeshTasks(job(task, None), job(mesh, Some(task)))
                }
                Input::MeshTasks { .. } => {
                    coverage.mesh_uncovered += 1;
                    return None;
                }
            };
            Some((tuple.name, input, job(tuple.fragment, None)))
        })
        .collect();
    if tuples.len() != roster.len() {
        eprintln!(
            "nvn.static_depth device stage domains uncovered indexed={} task_mesh={}",
            coverage.indexed_uncovered, coverage.mesh_uncovered,
        );
    }
    let mut products: Vec<_> = (0..jobs.len()).map(|_| StageProduct::Pending).collect();
    let (mut done, mut published) = (0, 0);
    progress(done, jobs.len())?;
    drive_startup(
        &jobs,
        || shaders.fork_graphics_startup(root, caps),
        |worker, (stage, task), cancel| {
            let result = worker.prepare_shadow_stage(stage, task.as_ref(), cancel);
            match result {
                Ok(Some(product)) => product.qualify(caps).map(|()| Some(product)),
                other => other,
            }
        },
        |result| {
            if let Some((index, result)) = result {
                done += 1;
                products[index] = match result {
                    Ok(Some(product)) => StageProduct::Ready(Box::new(product)),
                    decline => {
                        let (stage, _) = &jobs[index];
                        eprintln!(
                            "nvn.static_depth stage={:?} original={} uncovered={}",
                            stage.stage,
                            hex(stage.source),
                            decline.err().map_or_else(
                                || "unsupported stage/domain".into(),
                                |error| error.to_string(),
                            ),
                        );
                        StageProduct::Uncovered
                    }
                };
                while let Some(&(name, input, fragment)) = tuples.get(published) {
                    if input.pending(&products) || products[fragment].pending() {
                        break;
                    }
                    let prepared = input.product(&products).zip(products[fragment].ready());
                    match (input, prepared.is_some()) {
                        (StageJobs::Indexed(_), true) => coverage.indexed_ready += 1,
                        (StageJobs::Indexed(_), false) => coverage.indexed_uncovered += 1,
                        (StageJobs::MeshTasks(..), true) => coverage.mesh_ready += 1,
                        (StageJobs::MeshTasks(..), false) => coverage.mesh_uncovered += 1,
                    }
                    if let Some((input, fragment)) = prepared {
                        visit(name, input, fragment)?;
                    }
                    published += 1;
                }
            }
            progress(done, jobs.len())
        },
    )?;
    Ok(coverage)
}

#[derive(Clone, Copy)]
enum StageJobs {
    Indexed(usize),
    MeshTasks(usize, usize),
}

impl StageJobs {
    fn pending(self, products: &[StageProduct]) -> bool {
        match self {
            Self::Indexed(vertex) => products[vertex].pending(),
            Self::MeshTasks(task, mesh) => products[task].pending() || products[mesh].pending(),
        }
    }

    fn product(self, products: &[StageProduct]) -> Option<PreparedInput<'_>> {
        Some(match self {
            Self::Indexed(vertex) => PreparedInput::Indexed(products[vertex].ready()?),
            Self::MeshTasks(task, mesh) => PreparedInput::MeshTasks {
                task: products[task].ready()?,
                mesh: products[mesh].ready()?,
            },
        })
    }
}

enum StageProduct {
    Pending,
    Uncovered,
    Ready(Box<GraphicsStartupProduct>),
}

impl StageProduct {
    fn pending(&self) -> bool {
        matches!(self, Self::Pending)
    }

    fn ready(&self) -> Option<&GraphicsStartupProduct> {
        match self {
            Self::Ready(product) => Some(product),
            _ => None,
        }
    }
}
