//! Join authored programs to ordinary compiler products on the execution device.
//! Attachment classes specialize the fragment, not the other stages. Readiness
//! here doesn't qualify fetch, render state, or driver parts.
use super::{
    BootFault, fault,
    guest_shaders::{self, GraphicsStartupProduct, drive_startup, hex, startup_workers},
};
use shader::{
    Stage,
    archive::{SourceProgram, SourceStage},
    native::Scalar,
};
use std::{
    collections::{HashMap, HashSet, hash_map::Entry},
    path::Path,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Submission {
    Indexed,
    Mesh,
    TaskMesh,
}

pub(super) type Products<'a> = [Option<&'a GraphicsStartupProduct>; 4];
type ArchiveStages<'a> = [Option<&'a SourceStage>; 4];
type StageJobs = [Option<usize>; 4];

#[derive(Clone, Copy, Default)]
pub(super) struct Count {
    pub ready: usize,
    pub uncovered: usize,
}

#[derive(Default)]
pub(super) struct Coverage {
    pub declarations: usize,
    pub rejected: usize,
    by_submission: [Count; 3],
}

impl Coverage {
    pub(super) fn for_submission(&self, submission: Submission) -> Count {
        self.by_submission[submission as usize]
    }
}

fn stages(program: &SourceProgram) -> Option<(Submission, ArchiveStages<'_>)> {
    let mut stages = [None; 4];
    for stage in &program.stages {
        let slot = match stage.stage {
            Stage::Vertex => 0,
            Stage::Fragment => 1,
            Stage::Task => 2,
            Stage::Mesh => 3,
            _ => return None,
        };
        if stages[slot].replace(stage).is_some() {
            return None;
        }
    }
    let submission = match stages.map(|s| s.is_some()) {
        [true, true, false, false] => Submission::Indexed,
        [false, true, false, true] => Submission::Mesh,
        [false, true, true, true] => Submission::TaskMesh,
        _ => return None,
    };
    Some((submission, stages))
}

/// Stage jobs deduplicate over exact archive identity and paired Task across
/// one attachment class. Whole checked VS/FS/Task/Mesh tuples reach the
/// consumer in declaration order as each prefix becomes ready.
pub(super) fn prepare<'a>(
    programs: impl IntoIterator<Item = &'a SourceProgram>,
    allowed_submission: impl Fn(Submission) -> bool,
    colors: &[Scalar],
    shaders: &guest_shaders::State,
    compiler: &nvn::PipelineCompiler,
    root: &Path,
    mut progress: impl FnMut(usize, usize) -> Result<(), BootFault>,
    mut visit: impl FnMut(&str, Submission, Products<'_>) -> Result<(), BootFault>,
) -> Result<Coverage, BootFault> {
    use nvn::StageLibrary::{Cached, Compiled, Skipped};
    let caps = compiler.caps();
    let mut coverage = Coverage::default();
    let mut seen_tuples = HashSet::new();
    let mut seen_jobs = HashMap::new();
    let mut jobs = Vec::new();
    let mut tuples = Vec::new();
    let supported = |kind| match kind {
        Submission::Indexed => caps.canonical_vertex_inputs(),
        Submission::Mesh => caps.mesh_shader,
        Submission::TaskMesh => caps.mesh_shader && caps.task_shader,
    };
    for program in programs {
        coverage.declarations += 1;
        let Some((kind, stages)) = stages(program).filter(|(kind, _)| allowed_submission(*kind))
        else {
            coverage.rejected += 1;
            continue;
        };
        if !seen_tuples.insert(stages.map(|s| s.map(|s| s.source))) {
            continue;
        }
        if !supported(kind) {
            coverage.by_submission[kind as usize].uncovered += 1;
            continue;
        }
        let ids: StageJobs = std::array::from_fn(|slot| {
            let stage = stages[slot]?;
            let task = if slot == 3 { stages[2] } else { None };
            let key = (stage.source, task.map(|task| task.source));
            Some(match seen_jobs.entry(key) {
                Entry::Occupied(entry) => *entry.get(),
                Entry::Vacant(entry) => {
                    let index = jobs.len();
                    jobs.push((stage, task));
                    *entry.insert(index)
                }
            })
        });
        tuples.push((&program.name, kind, ids));
    }
    if coverage.declarations == 0 {
        return Err(fault("no authored graphics declarations"));
    }
    let (mut done, mut published) = (0, 0);
    let (mut libraries_compiled, mut libraries_cached, mut libraries_skipped, mut libraries_errors) =
        (0, 0, 0, 0);
    let workers = startup_workers(jobs.len());
    let mut products: Vec<_> = (0..jobs.len()).map(|_| StageProduct::Pending).collect();
    progress(done, jobs.len())?;
    drive_startup(
        &jobs,
        || shaders.fork_graphics_startup(root, caps),
        |worker, &(stage, task), cancel| {
            let Some(product) = worker.prepare_authored(stage, task, colors, cancel)? else {
                return Ok(None);
            };
            product.qualify(caps)?;
            let library = product.prewarm_library(compiler, workers, cancel);
            Ok(Some((product, library)))
        },
        |result: Option<(usize, Result<_, BootFault>)>| {
            if let Some((index, result)) = result {
                done += 1;
                products[index] = match result {
                    Ok(Some((product, library))) => {
                        match library {
                            Ok(Compiled) => libraries_compiled += 1,
                            Ok(Cached) => libraries_cached += 1,
                            Ok(Skipped) => libraries_skipped += 1,
                            Err(error) => {
                                libraries_errors += 1;
                                eprintln!(
                                    "nvn.authored_stage independent_library_unavailable stage={:?} original={}: {error}",
                                    jobs[index].0.stage,
                                    hex(jobs[index].0.source),
                                );
                            }
                        }
                        // Independent default-rate library readiness is not
                        // required for the complete, exact tuple to qualify.
                        StageProduct::Ready(Box::new(product))
                    }
                    decline => {
                        let (stage, _) = jobs[index];
                        eprintln!(
                            "nvn.authored_stage stage={:?} original={} uncovered={}",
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
                while let Some((name, kind, indices)) = tuples.get(published) {
                    if indices.iter().flatten().any(|&i| products[i].pending()) {
                        break;
                    }
                    let count = &mut coverage.by_submission[*kind as usize];
                    if indices
                        .iter()
                        .flatten()
                        .any(|&i| products[i].ready().is_none())
                    {
                        count.uncovered += 1;
                    } else {
                        let tuple = indices.map(|index| index.and_then(|i| products[i].ready()));
                        count.ready += 1;
                        visit(name, *kind, tuple)?;
                    }
                    published += 1;
                }
            }
            progress(done, jobs.len())
        },
    )?;
    eprintln!(
        "nvn.authored_stage independent_libraries compiled={libraries_compiled} cached={libraries_cached} skipped={libraries_skipped} errors={libraries_errors}"
    );
    Ok(coverage)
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
