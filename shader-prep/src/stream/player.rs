//! Local startup publishes CPU products into the ordinary live compiler store.
use super::*;

#[derive(Debug, Default)]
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
}

/// Call under the profile lease, after selecting the actual execution device.
/// The returned counts describe checked archive work, not whole-game coverage.
/// Only individually published compiler products and eligibility records survive
/// interruption; no recipe history, render state or pipeline readiness is loaded.
pub fn prepare_archive_stages(
    romfs: &Path,
    cache: &Path,
    target: CpuPreparationTarget,
    mut progress: impl FnMut(&'static str, usize, usize) -> Result<(), String>,
) -> Result<ArchiveStageReport, String> {
    n::verify_optimizer().map_err(|error| error.to_string())?;
    let root = cache.join("native-source");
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
                        sources::Event::Variant { .. } => report.products += 1,
                        sources::Event::Typed { .. } => report.requires_runtime_specialization += 1,
                        sources::Event::Unavailable { .. } => report.unavailable += 1,
                    }
                }
                progress(ORIGINALS, report.completed, digests.len())
            },
        )?;
    }
    const VERTEX_INPUTS: &str = "Reading asset vertex declarations";
    progress(VERTEX_INPUTS, 0, 0)?;
    let candidates = candidates::Candidates::new(
        &root,
        Some(assets),
        target,
        Some((target.graphics_subgroups, target.sampled_limit)),
        |done, total| progress(VERTEX_INPUTS, done, total),
    )?;
    const CANDIDATES: &str = "Preparing asset vertex variants";
    let total = candidates.len();
    progress(CANDIDATES, 0, total)?;
    for begin in (0..total).step_by(sources::CHUNK_SIZE) {
        let assigned: Vec<_> = (begin..(begin + sources::CHUNK_SIZE).min(total)).collect();
        candidates.compile(&root, &assigned, target, &compiler, |event| {
            match event {
                Some(candidates::Event::Ready { .. }) => report.candidate_products += 1,
                Some(candidates::Event::Unavailable {
                    identity, detail, ..
                }) => {
                    report.candidate_unavailable += 1;
                    if report.candidate_unavailable <= 8 {
                        eprintln!(
                            "nvn: archive vertex variant unavailable candidate={}: {detail}",
                            hex(&identity)
                        );
                    }
                }
                None => {}
            }
            progress(
                CANDIDATES,
                report.candidate_products + report.candidate_unavailable,
                total,
            )
        })?;
    }
    Ok(report)
}
