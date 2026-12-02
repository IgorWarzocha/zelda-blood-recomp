//! Local startup publishes CPU products into the ordinary live compiler store.
use super::*;
use serde::{Deserialize, Serialize};
mod receipt;

#[derive(Debug, Default, Deserialize, Serialize)]
pub struct ArchiveStageReport {
    pub declared_programs: usize,
    pub declared_stages: usize,
    pub sources: usize,
    pub completed: usize,
    pub products: usize,
    pub requires_runtime_specialization: usize,
    pub unavailable: usize,
    pub candidate_products: usize,
    pub candidate_unavailable: usize,
    /// Unique compute declarations, including runtime-typed and failed sources.
    pub compute_sources: usize,
    #[serde(skip)]
    pub reused: bool,
    candidate_jobs: usize,
    compute_candidates: Vec<[u8; 32]>,
    typed_sources: Vec<String>,
    source_failures: Vec<Issue>,
    candidate_failures: Vec<Issue>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Issue {
    index: usize,
    identity: String,
    detail: String,
}

impl ArchiveStageReport {
    /// Descriptor-free products from the actual original-stage pass. The
    /// device consumer still owns exact executable and launch qualification.
    pub fn compute_candidates(&self) -> &[[u8; 32]] {
        &self.compute_candidates
    }

    fn is_accounted(&self) -> bool {
        self.sources != 0
            && self.completed == self.sources
            && self.requires_runtime_specialization == self.typed_sources.len()
            && self.unavailable == self.source_failures.len()
            && self
                .products
                .checked_add(self.requires_runtime_specialization)
                .and_then(|count| count.checked_add(self.unavailable))
                == Some(self.sources)
            && self.candidate_unavailable == self.candidate_failures.len()
            && self.compute_sources <= self.sources
            && self.compute_candidates.len() <= self.compute_sources
            && self
                .compute_candidates
                .windows(2)
                .all(|pair| pair[0] < pair[1])
            && self
                .candidate_products
                .checked_add(self.candidate_unavailable)
                == Some(self.candidate_jobs)
            && self
                .candidate_failures
                .iter()
                .all(|issue| issue.index < self.candidate_jobs)
            && self
                .candidate_failures
                .windows(2)
                .all(|pair| pair[0].index < pair[1].index)
    }
}

/// Call under the profile lease, after selecting the actual execution device.
/// The returned counts describe checked archive work, not whole-game coverage.
/// A matching completed pass skips discovery and per-product inspection. An
/// interrupted pass leaves only individually published products; this result
/// never grants render-state, runtime specialization or driver readiness.
pub fn prepare_archive_stages(
    romfs: &Path,
    cache: &Path,
    target: CpuPreparationTarget,
    mut progress: impl FnMut(&'static str, usize, usize) -> Result<(), String>,
) -> Result<ArchiveStageReport, String> {
    n::verify_optimizer().map_err(|error| error.to_string())?;
    let root = cache.join("native-source");
    let inputs = receipt::Inputs::capture(romfs, target)?;
    let store = receipt::Store::capture(&root)?;
    if let Some(prior) = match receipt::Receipt::read(&root) {
        Ok(prior) => prior,
        Err(reason) => {
            eprintln!("nvn: archive stage pass receipt rejected: {reason}");
            None
        }
    } {
        if prior.inputs == inputs && prior.store == store {
            let mut report = prior.report;
            eprintln!(
                "nvn: current archive stage pass reused; skipping discovery and original-stage checks; retrying_candidate_jobs={}",
                report.candidate_unavailable,
            );
            progress(
                "Archive shader stages checked",
                report.completed,
                report.sources,
            )?;
            if report.candidate_unavailable == 0 {
                return Ok(report);
            }
            let assets =
                discovery::prepare_shader_sources_with_assets(romfs, cache, &mut |done, total| {
                    progress("Reading shader archive plan", done, total)
                })?;
            if prepare_candidates(&root, assets, target, &mut report, true, &mut progress)? {
                return publish(&root, romfs, target, inputs, report);
            }
            eprintln!(
                "nvn: retained candidate job no longer matches its archive plan; rebuilding stage pass"
            );
        } else {
            eprintln!("nvn: archive stage pass inputs or compiler store changed; checking stages");
        }
    }

    const DISCOVERY: &str = "Discovering shader archives";
    progress(DISCOVERY, 0, 0)?;
    let assets =
        discovery::prepare_shader_sources_with_assets(romfs, cache, &mut |done, total| {
            progress(DISCOVERY, done, total)
        })?;
    let inventory =
        shader::archive::SourceInventory::load_native(&root).map_err(|error| error.0)?;
    let stages = inventory
        .programs
        .iter()
        .flat_map(|program| &program.stages);
    let declared_stages = stages.clone().count();
    let compute_sources = stages
        .clone()
        .filter(|stage| stage.stage == shader::Stage::Compute)
        .map(|stage| stage.source)
        .collect::<HashSet<_>>()
        .len();
    let mut seen = HashSet::new();
    let digests: Vec<_> = stages
        .filter_map(|stage| seen.insert(stage.source).then_some(stage.source))
        .collect();
    if digests.is_empty() {
        return Err("checked archive has no native stage declarations".into());
    }
    let mut report = ArchiveStageReport {
        declared_programs: inventory.programs.len(),
        declared_stages,
        compute_sources,
        sources: digests.len(),
        ..Default::default()
    };
    drop(inventory);
    drop(seen);
    let mut compiler = n::Compiler::default();
    compiler.set_directory(&root);
    const ORIGINALS: &str = "Preparing archive shader stages";
    progress(ORIGINALS, 0, digests.len())?;
    for begin in (0..digests.len()).step_by(sources::CHUNK_SIZE) {
        let assigned: Vec<_> = (begin..(begin + sources::CHUNK_SIZE).min(digests.len())).collect();
        sources::compile_filtered(
            &root,
            &digests,
            &[],
            target,
            compiler.fork_worker(),
            &assigned,
            |event| {
                if let Some(event) = event {
                    report.completed += 1;
                    match event {
                        sources::Event::Variant { index, artifact } => {
                            report.products += 1;
                            if artifact.stage == n::Stage::Compute
                                && artifact.interface.images.is_empty()
                                && artifact.interface.samplers.is_empty()
                            {
                                report.compute_candidates.push(digests[index]);
                            }
                        }
                        sources::Event::Typed { source, .. } => {
                            report.requires_runtime_specialization += 1;
                            report.typed_sources.push(hex(&source));
                        }
                        // The source worker returns this only for deterministic
                        // compiler Shader errors. I/O/optimizer/cancel fail the
                        // pass rather than poisoning a subsequent launch.
                        sources::Event::Unavailable {
                            index,
                            source,
                            detail,
                        } => {
                            report.unavailable += 1;
                            report.source_failures.push(Issue {
                                index,
                                identity: hex(&source),
                                detail,
                            });
                        }
                    }
                }
                progress(ORIGINALS, report.completed, digests.len())
            },
        )?;
    }
    report
        .source_failures
        .sort_unstable_by_key(|issue| issue.index);
    report.typed_sources.sort_unstable();
    report.compute_candidates.sort_unstable();
    prepare_candidates(&root, assets, target, &mut report, false, &mut progress)?;
    publish(&root, romfs, target, inputs, report)
}

fn prepare_candidates(
    root: &Path,
    assets: shader::archive::vertex_profiles::Inventory,
    target: CpuPreparationTarget,
    report: &mut ArchiveStageReport,
    retry: bool,
    progress: &mut impl FnMut(&'static str, usize, usize) -> Result<(), String>,
) -> Result<bool, Error> {
    const VERTEX_INPUTS: &str = "Reading asset vertex declarations";
    progress(VERTEX_INPUTS, 0, 0)?;
    let candidates = candidates::Candidates::new(
        root,
        Some(assets),
        target,
        Some((target.graphics_subgroups, target.sampled_limit)),
        |done, total| progress(VERTEX_INPUTS, done, total),
    )?;
    const CANDIDATES: &str = "Preparing asset vertex variants";
    let assigned: Vec<_> = if retry {
        if report.candidate_jobs != candidates.len()
            || report.candidate_failures.iter().any(|issue| {
                candidates
                    .job_identity(issue.index)
                    .is_none_or(|id| hex(&id) != issue.identity)
            })
        {
            return Ok(false);
        }
        report
            .candidate_failures
            .drain(..)
            .map(|issue| issue.index)
            .collect()
    } else {
        report.candidate_jobs = candidates.len();
        (0..report.candidate_jobs).collect()
    };
    report.candidate_unavailable = 0;
    let before = report.candidate_products;
    let total = assigned.len();
    progress(CANDIDATES, 0, total)?;
    let mut compiler = n::Compiler::default();
    compiler.set_directory(root);
    for batch in assigned.chunks(sources::CHUNK_SIZE) {
        candidates.compile(root, batch, target, &compiler, |event| {
            match event {
                Some(candidates::Event::Ready { .. }) => report.candidate_products += 1,
                Some(candidates::Event::Unavailable {
                    index,
                    identity,
                    detail,
                }) => {
                    report.candidate_unavailable += 1;
                    let identity = hex(&identity);
                    if report.candidate_unavailable <= 8 {
                        eprintln!(
                            "nvn: archive vertex variant unavailable candidate={identity}: {detail}"
                        );
                    }
                    report.candidate_failures.push(Issue {
                        index,
                        identity,
                        detail,
                    });
                }
                None => {}
            }
            progress(
                CANDIDATES,
                report.candidate_products - before + report.candidate_unavailable,
                total,
            )
        })?;
    }
    report
        .candidate_failures
        .sort_unstable_by_key(|issue| issue.index);
    Ok(true)
}

fn publish(
    root: &Path,
    romfs: &Path,
    target: CpuPreparationTarget,
    inputs: receipt::Inputs,
    report: ArchiveStageReport,
) -> Result<ArchiveStageReport, Error> {
    if inputs != receipt::Inputs::capture(romfs, target)? {
        return Err("archive stage pass inputs changed during preparation".into());
    }
    receipt::Receipt {
        inputs,
        store: receipt::Store::capture(root)?,
        report,
    }
    .write(root)
}
