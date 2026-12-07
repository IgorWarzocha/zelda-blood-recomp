//! Local startup publishes CPU products into the ordinary live compiler store.
use super::*;
use candidates::OriginalVariant;
use serde::{Deserialize, Serialize};
mod libraries;
mod receipt;
pub use libraries::ArchiveLibraries;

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
    pub libraries: ArchiveLibraries,
    #[serde(skip)]
    pub reused: bool,
    candidate_jobs: usize,
    compute_candidates: Vec<[u8; 32]>,
    mixed_sampled: VariantRoster,
    guarded_constants: VariantRoster,
    split_sampled_slots: VariantRoster,
    typed_sources: Vec<String>,
    source_failures: Vec<Issue>,
    candidate_failures: Vec<Issue>,
}

#[derive(Debug, Default, Deserialize, Serialize)]
struct VariantRoster {
    sources: Vec<[u8; 32]>,
    ready: Vec<[u8; 32]>,
}

impl VariantRoster {
    fn is_accounted(&self, products: usize) -> bool {
        self.sources.len() <= products
            && self.sources.windows(2).all(|pair| pair[0] < pair[1])
            && self.ready.windows(2).all(|pair| pair[0] < pair[1])
            && self
                .ready
                .iter()
                .all(|id| self.sources.binary_search(id).is_ok())
    }
}

#[derive(Debug, Deserialize, Serialize)]
struct Issue {
    index: usize,
    identity: String,
    detail: String,
}

impl ArchiveStageReport {
    /// Compute products from the actual original-stage pass. The device
    /// consumer still owns exact executable and launch qualification.
    pub fn compute_candidates(&self) -> &[[u8; 32]] {
        &self.compute_candidates
    }

    /// Archive-source IDs with the optional mixed image executable present in
    /// the ordinary checked store. This is CPU readiness, not a driver proof.
    pub fn mixed_sampled_candidates(&self) -> &[[u8; 32]] {
        &self.mixed_sampled.ready
    }

    /// Canonical Vertex companions whose original guarded CPU artifact is
    /// present. A failed live extent proof selects these, never the fast code.
    pub fn guarded_constants_candidates(&self) -> &[[u8; 32]] {
        &self.guarded_constants.ready
    }

    /// Original-owned slot partitions, without authorizing any live null row.
    pub fn split_sampled_slot_candidates(&self) -> &[[u8; 32]] {
        &self.split_sampled_slots.ready
    }

    fn is_accounted(&self) -> bool {
        let variants = [
            &self.mixed_sampled,
            &self.guarded_constants,
            &self.split_sampled_slots,
        ];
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
            && self.compute_candidates.len() <= self.products
            && self
                .libraries
                .is_accounted(self.products - self.compute_candidates.len())
            && self
                .compute_candidates
                .windows(2)
                .all(|pair| pair[0] < pair[1])
            && variants
                .iter()
                .all(|roster| roster.is_accounted(self.products))
            && variants
                .iter()
                .try_fold(0usize, |n, roster| n.checked_add(roster.ready.len()))
                .is_some_and(|ready| ready <= self.candidate_products)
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
            if root.join(n::native_products_filename()).exists() {
                let assets = discovery::prepare_shader_sources_with_assets(
                    romfs,
                    cache,
                    &mut |done, total| progress("Reading shader archive plan", done, total),
                )?;
                if prepare_candidates(
                    &root,
                    Some(assets),
                    target,
                    &mut report,
                    true,
                    &mut progress,
                )? {
                    return publish(&root, romfs, target, inputs, report);
                }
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
    let mut report = prepare_originals(&root, target, None, &mut progress)?;
    prepare_candidates(
        &root,
        Some(assets),
        target,
        &mut report,
        false,
        &mut progress,
    )?;
    publish(&root, romfs, target, inputs, report)
}

/// Explicit bounded developer selection. It uses the ordinary products but
/// cannot publish or replace the complete archive pass receipt.
pub fn prepare_selected_archive_stages(
    root: &Path,
    target: CpuPreparationTarget,
    selected: &HashSet<[u8; 32]>,
    mut progress: impl FnMut(&'static str, usize, usize) -> Result<(), String>,
) -> Result<ArchiveStageReport, Error> {
    n::verify_optimizer().map_err(|error| error.to_string())?;
    let mut report = prepare_originals(root, target, Some(selected), &mut progress)?;
    prepare_candidates(root, None, target, &mut report, false, &mut progress)?;
    Ok(report)
}

fn prepare_originals(
    root: &Path,
    target: CpuPreparationTarget,
    selected: Option<&HashSet<[u8; 32]>>,
    progress: &mut impl FnMut(&'static str, usize, usize) -> Result<(), String>,
) -> Result<ArchiveStageReport, Error> {
    let inventory = shader::archive::SourceInventory::load_native(root).map_err(|error| error.0)?;
    let pairs = sources::archive_pairs(&inventory)?;
    let selected = selected.map(|sources| {
        let mut closure = sources.clone();
        closure.extend(
            sources
                .iter()
                .filter_map(|id| pairs.get(id).map(|pair| pair.task)),
        );
        closure
    });
    let nominated = |stage: &shader::archive::SourceStage| {
        selected
            .as_ref()
            .is_none_or(|sources| sources.contains(&stage.source))
    };
    let programs = inventory
        .programs
        .iter()
        .filter(|program| program.stages.iter().any(nominated));
    let stages = programs
        .clone()
        .flat_map(|program| &program.stages)
        .filter(|stage| nominated(stage));
    let declared_stages = stages.clone().count();
    let independent = libraries::independent_sources(&inventory);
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
    if digests.is_empty()
        || selected
            .as_ref()
            .is_some_and(|sources| sources.len() != digests.len())
    {
        return Err("empty archive stage scope or selection outside checked archive".into());
    }
    let mut report = ArchiveStageReport {
        declared_programs: programs.count(),
        declared_stages,
        compute_sources,
        sources: digests.len(),
        ..Default::default()
    };
    drop(inventory);
    let originals: Vec<_> = digests
        .iter()
        .copied()
        .map(|digest| sources::Original {
            digest,
            pair: pairs.get(&digest).copied(),
        })
        .collect();
    let declared_pairs = pairs
        .values()
        .copied()
        .filter(|pair| seen.contains(&pair.mesh));
    let mut ready_pair_members = HashSet::new();
    let mut compiler = n::Compiler::default();
    compiler.set_directory(root);
    const ORIGINALS: &str = "Preparing archive shader stages";
    progress(ORIGINALS, 0, digests.len())?;
    for begin in (0..digests.len()).step_by(sources::CHUNK_SIZE) {
        let assigned: Vec<_> = (begin..(begin + sources::CHUNK_SIZE).min(digests.len())).collect();
        sources::compile_filtered(
            root,
            &originals,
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
                            if matches!(artifact.stage, n::Stage::Task)
                                || originals[index].pair.is_some()
                            {
                                ready_pair_members.insert(digests[index]);
                            }
                            if artifact.stage == n::Stage::Compute {
                                report.compute_candidates.push(digests[index]);
                            }
                            if (artifact.stage == n::Stage::Fragment
                                || (artifact.stage == n::Stage::Vertex
                                    && target.canonical_vertex_inputs))
                                && artifact
                                    .interface
                                    .required_features
                                    .runtime_descriptor_array
                                && artifact
                                    .interface
                                    .image_uses
                                    .iter()
                                    .any(|usage| usage.supports_canonical_uint())
                            {
                                report.mixed_sampled.sources.push(digests[index]);
                            }
                            if target.may_need_guarded_constants(
                                artifact.program,
                                &artifact.interface.constants,
                            ) {
                                report.guarded_constants.sources.push(digests[index]);
                            }
                            if target.canonical_vertex_inputs
                                && target.sampled_limit >= 2
                                && n::has_vertex_sampled_slot_split(
                                    artifact.program,
                                    &artifact.interface.image_uses,
                                )
                            {
                                report.split_sampled_slots.sources.push(digests[index]);
                            }
                            if artifact.stage != n::Stage::Compute {
                                report.libraries.original(
                                    digests[index],
                                    &artifact,
                                    &independent,
                                    target.canonical_vertex_inputs,
                                );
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
    report.libraries.finish();
    report
        .libraries
        .qualify_pairs(declared_pairs, &ready_pair_members);
    report.mixed_sampled.sources.sort_unstable();
    report.guarded_constants.sources.sort_unstable();
    report.split_sampled_slots.sources.sort_unstable();
    Ok(report)
}

fn prepare_candidates(
    root: &Path,
    assets: Option<shader::archive::vertex_profiles::Inventory>,
    target: CpuPreparationTarget,
    report: &mut ArchiveStageReport,
    retry: bool,
    progress: &mut impl FnMut(&'static str, usize, usize) -> Result<(), String>,
) -> Result<bool, Error> {
    const VERTEX_INPUTS: &str = "Reading asset vertex declarations";
    progress(VERTEX_INPUTS, 0, 0)?;
    let mut candidates = candidates::Candidates::new(
        root,
        assets,
        target,
        Some((target.graphics_subgroups, target.sampled_limit)),
        |done, total| progress(VERTEX_INPUTS, done, total),
    )?;
    for (kind, roster, label) in [
        (
            OriginalVariant::MixedSampled,
            &report.mixed_sampled,
            "Planning archive sampled layouts",
        ),
        (
            OriginalVariant::GuardedConstants,
            &report.guarded_constants,
            "Planning guarded vertex constant banks",
        ),
        (
            OriginalVariant::SplitSampledSlots,
            &report.split_sampled_slots,
            "Planning split vertex sampled slots",
        ),
    ] {
        candidates.append_originals(root, &roster.sources, target, kind, |done, total| {
            progress(label, done, total)
        })?;
    }
    const CANDIDATES: &str = "Preparing archive shader variants";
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
                Some(candidates::Event::Ready { index, .. }) => {
                    report.candidate_products += 1;
                    if let Some((kind, original)) = candidates.original_variant(index) {
                        match kind {
                            OriginalVariant::MixedSampled => &mut report.mixed_sampled,
                            OriginalVariant::GuardedConstants => &mut report.guarded_constants,
                            OriginalVariant::SplitSampledSlots => &mut report.split_sampled_slots,
                        }
                        .ready
                        .push(original);
                    }
                }
                Some(candidates::Event::Unavailable {
                    index,
                    identity,
                    detail,
                }) => {
                    report.candidate_unavailable += 1;
                    let identity = hex(&identity);
                    if report.candidate_unavailable <= 8 {
                        eprintln!(
                            "nvn: archive shader variant unavailable candidate={identity}: {detail}"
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
    report.mixed_sampled.ready.sort_unstable();
    report.guarded_constants.ready.sort_unstable();
    report.split_sampled_slots.ready.sort_unstable();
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
    n::seal_native_products(root)?;
    receipt::Receipt {
        inputs,
        store: receipt::Store::capture(root)?,
        report,
    }
    .write(root)
}
