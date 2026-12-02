//! Per-product publication from the normal complete production work list.
use super::*;
use publication::*;
use std::{collections::HashSet, io::Write, time::Instant};
mod candidates;
mod coverage;
mod graphics;
mod player;
mod publication;
pub(super) mod selection;
pub(super) use graphics::prepare_selected as prepare_selected_graphics;
pub use player::{
    ArchiveLibraries, ArchiveStageReport, prepare_archive_stages, prepare_selected_archive_stages,
};

#[derive(Debug)]
pub struct CpuPreparationReport {
    pub unresolved_declarations: usize,
    pub coverage_manifest: PathBuf,
}

pub(super) fn run(
    root: &Path,
    target: CpuPreparationTarget,
    graphics_device: Option<graphics::Device>,
    assets: Option<shader::archive::vertex_profiles::Inventory>,
    receipts: &mut dyn Write,
) -> Result<CpuPreparationReport, Error> {
    let started = Instant::now();
    let originals = archive_originals(root)?;
    let digests: Vec<_> = originals.iter().map(|job| job.digest).collect();
    let mut compiler = n::Compiler::default();
    compiler.set_directory(root);
    let candidates =
        candidates::Candidates::new(root, assets, target, graphics_device, |_, _| Ok(()))?;
    let mut work_bytes = work_identity(&digests, &[])?.into_bytes();
    work_bytes.extend_from_slice(b"NVN-OFFLINE-ARCHIVE-DECLARATIONS-1");
    work_bytes.push(1);
    candidates.work_bytes(&mut work_bytes);
    work_bytes.extend_from_slice(format!("{target:?}{graphics_device:?}").as_bytes());
    let work = hex(&n::preparation_digest(&work_bytes));
    let header = format!(
        "\"version\":4,\"compiler\":{},\"work\":{},\"optimize\":1,\"policy\":\"chunks\",\"chunk_size\":{},\"sources\":{},\"recipes\":0,\"graphics\":0,\"candidates\":{}",
        string(n::compiler_identity()),
        string(&work),
        sources::CHUNK_SIZE,
        digests.len(),
        candidates.len()
    );
    write(
        receipts,
        &format!("{{\"kind\":\"inventory\",{header},\"files\":[]}}"),
    )?;
    let mut coverage = coverage::Coverage::new(root, true, &work, target, graphics_device)?;
    coverage.assets(&candidates);
    publish_coverage(&coverage, receipts)?;
    let mut lookup = compiler.fork_worker();
    let mut artifacts = 0;
    let mut graphics_artifacts = 0;
    let mut events = 0;
    let mut typed = 0;
    let mut unavailable = 0;
    let mut candidate_artifacts = 0;
    let mut candidate_unavailable = 0;
    let mut candidate_cache_hits = 0;
    let source_offset = candidates.len();
    let total = source_offset + digests.len();
    for start in (0..total).step_by(sources::CHUNK_SIZE) {
        let end = total.min(start + sources::CHUNK_SIZE);
        let before = events;
        let candidate_assigned: Vec<_> = (start..end.min(source_offset)).collect();
        let prepared = candidates.publish(
            root,
            &candidate_assigned,
            0,
            target,
            &mut compiler,
            &mut coverage,
            receipts,
        )?;
        candidate_artifacts += prepared.artifacts;
        candidate_unavailable += prepared.unavailable;
        candidate_cache_hits += prepared.warm;
        events += prepared.artifacts + prepared.unavailable;
        publish_coverage(&coverage, receipts)?;
        let source_assigned: Vec<_> = (start.max(source_offset)..end)
            .map(|i| i - source_offset)
            .collect();
        let sources = sources::compile_filtered(
            root,
            &originals,
            &[],
            target,
            compiler.fork_worker(),
            &source_assigned,
            |event| {
                let Some(event) = event else {
                    return Ok(());
                };
                let (index, outcome, fingerprint, detail, files) = match event {
                    sources::Event::Variant { index, artifact } => {
                        let source = originals[index].load(root)?;
                        let spec = target.original_specialization(&source).map_err(failure)?;
                        let files = lookup
                            .prepared_files(&source, &spec)
                            .map_err(|e| failure(e.to_string()))?;
                        coverage.source(
                            digests[index],
                            "compiled",
                            Some(artifact.fingerprint),
                            None,
                        );
                        let outcome = if artifact.stage == n::Stage::Compute {
                            artifacts += 1;
                            "compute"
                        } else {
                            graphics_artifacts += 1;
                            "graphics"
                        };
                        (
                            index,
                            outcome,
                            Some(hex(&artifact.fingerprint)),
                            None,
                            files,
                        )
                    }
                    sources::Event::Typed { index, source } => {
                        check_input(index, &source, &digests)?;
                        coverage.source(source, "typed", None, None);
                        let source = n::Source::load_original(root, &source).map_err(failure)?;
                        let files = lookup
                            .prepared_eligibility_files(&source)
                            .map_err(|e| failure(e.to_string()))?;
                        if files.is_empty() {
                            return Err(failure(
                                "typed source has no complete eligibility receipt",
                            ));
                        }
                        (index, "typed", None, None, files)
                    }
                    sources::Event::Unavailable {
                        index,
                        source,
                        detail,
                    } => {
                        check_input(index, &source, &digests)?;
                        coverage.source(source, "unavailable", None, Some(detail.clone()));
                        (index, "unavailable", None, Some(detail), Vec::new())
                    }
                };
                let input = digests[index];
                publish_outcome(
                    receipts,
                    index + source_offset,
                    &input,
                    outcome,
                    fingerprint.as_deref(),
                    detail.as_deref(),
                    &files,
                )?;
                events += 1;
                Ok(())
            },
        )?;
        typed += sources.typed;
        unavailable += sources.unavailable;
        for worker in sources.compilers {
            compiler
                .merge_prepared(worker)
                .map_err(|e| failure(e.to_string()))?;
        }
        if events - before != end - start {
            return Err(failure(
                "CPU work chunk finished without its exact outcomes",
            ));
        }
        publish_coverage(&coverage, receipts)?;
    }
    let complete = coverage.save(root, true)?;
    let report = CpuPreparationReport {
        unresolved_declarations: coverage.unresolved(),
        coverage_manifest: complete.0.clone(),
    };
    if events != total {
        return Err(failure("CPU preparation outcomes incomplete"));
    }
    write(
        receipts,
        &format!(
            "{{\"kind\":\"done\",{header},\"artifacts\":{artifacts},\"graphics_artifacts\":{graphics_artifacts},\"generic_graphics_artifacts\":0,\"candidate_artifacts\":{candidate_artifacts},\"candidate_cache_hits\":{candidate_cache_hits},\"typed\":{typed},\"unavailable\":{},\"events\":{events},\"declared_programs\":{},\"declared_stages\":{},\"unresolved_declarations\":{},\"whole_title_ready\":false,\"coverage_files\":{}}}",
            unavailable + candidate_unavailable,
            coverage.programs(),
            coverage.stages(),
            report.unresolved_declarations,
            file_list(&[complete])?
        ),
    )?;
    eprintln!(
        "prepare-shaders: complete events={events} compute={artifacts} graphics={graphics_artifacts} candidates={candidate_artifacts} elapsed_ms={}; checked CPU products only",
        started.elapsed().as_millis(),
    );
    Ok(report)
}

fn check_input(index: usize, source: &[u8; 32], digests: &[[u8; 32]]) -> Result<(), Error> {
    let expected = digests.get(index);
    if expected != Some(source) {
        return Err(failure(
            "CPU outcome input identity differs from its work index",
        ));
    }
    Ok(())
}

pub(super) fn failure(detail: impl Into<String>) -> Error {
    detail.into()
}

fn archive_originals(root: &Path) -> Result<Vec<sources::Original>, Error> {
    let inventory = shader::archive::SourceInventory::load_native(root)
        .map_err(|error| format!("native source inventory: {error:?}"))?;
    let unique: HashSet<_> = inventory
        .programs
        .iter()
        .flat_map(|program| program.stages.iter().map(|stage| stage.source))
        .collect();
    let mut digests: Vec<_> = unique.into_iter().collect();
    digests.sort_unstable();
    let pairs = sources::archive_pairs(&inventory)?;
    Ok(digests
        .into_iter()
        .map(|digest| sources::Original {
            digest,
            pair: pairs.get(&digest).copied(),
        })
        .collect())
}

// Bind preparation receipts to the exact ordered source and typed work list.
fn work_identity(digests: &[[u8; 32]], recipes: &[Recipe]) -> Result<String, Error> {
    let mut bytes = b"NVN-PREPARATION-WORK-1".to_vec();
    bytes.extend_from_slice(&(digests.len() as u64).to_le_bytes());
    for digest in digests {
        bytes.extend_from_slice(digest);
    }
    bytes.extend_from_slice(&(recipes.len() as u64).to_le_bytes());
    for recipe in recipes {
        let payload = recipe.payload()?;
        bytes.extend_from_slice(&(payload.len() as u64).to_le_bytes());
        bytes.extend_from_slice(&payload);
    }
    Ok(n::preparation_digest(&bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}
