//! Per-product publication from the normal complete production work list.
use super::*;
use crate::work::work_identity;
use publication::*;
use std::{
    io::{BufRead, Write},
    time::Instant,
};
mod candidates;
mod claims;
mod coverage;
mod graphics;
mod input_inventory;
mod publication;

#[derive(Debug)]
pub struct CpuPreparationReport {
    pub graphics_unavailable: usize,
    pub unresolved_declarations: usize,
    pub coverage_manifest: PathBuf,
}

pub(super) fn run(
    root: &Path,
    scope: NativePreparationScope,
    target: CpuPreparationTarget,
    graphics_device: Option<graphics::Device>,
    assets: Option<shader::archive::vertex_profiles::Inventory>,
    mut claims: Option<&mut dyn BufRead>,
    receipts: &mut dyn Write,
) -> Result<CpuPreparationReport, Error> {
    let started = Instant::now();
    let digests = scope.digests(root)?;
    let recipes = recipes::load(root, scope.recipe_files())?;
    let mut compiler = n::Compiler::default();
    compiler.set_directory(root);
    let graphics_keys = match &scope {
        NativePreparationScope::PreparedArchive { graphics_keys, .. } => graphics_keys.clone(),
        _ => graphics::inventory(root, &mut compiler)?,
    };
    let candidates = candidates::Candidates::new(root, assets, target, graphics_device)?;
    let mut work_bytes = work_identity(&digests, &recipes)?.into_bytes();
    work_bytes.extend_from_slice(b"NVN-OFFLINE-GRAPHICS-WORK-2");
    work_bytes.push(u8::from(
        n::optimization_enabled().map_err(|e| failure(e.to_string()))?,
    ));
    for key in &graphics_keys {
        work_bytes.extend_from_slice(key);
    }
    candidates.work_bytes(&mut work_bytes);
    work_bytes.extend_from_slice(format!("{target:?}{graphics_device:?}").as_bytes());
    let work = hex(&n::preparation_digest(&work_bytes));
    let optimize = u8::from(n::optimization_enabled().map_err(|e| failure(e.to_string()))?);
    let header = format!(
        "\"version\":4,\"compiler\":{},\"work\":{},\"optimize\":{optimize},\"policy\":\"chunks\",\"chunk_size\":{},\"sources\":{},\"recipes\":{},\"graphics\":{},\"candidates\":{}",
        string(n::compiler_identity()),
        string(&work),
        sources::CHUNK_SIZE,
        digests.len(),
        recipes.len(),
        graphics_keys.len(),
        candidates.len()
    );
    if scope.is_archive() {
        inventory(root, &digests, &recipes, &graphics_keys, receipts)?;
    }
    write(
        receipts,
        &format!("{{\"kind\":\"inventory\",{header},\"files\":[]}}"),
    )?;
    let mut coverage =
        coverage::Coverage::new(root, scope.is_archive(), &work, target, graphics_device)?;
    coverage.assets(&candidates);
    publish_coverage(root, &coverage, receipts)?;
    let mut lookup = compiler.fork_worker();
    let mut artifacts = 0;
    let mut events = 0;
    let mut typed = 0;
    let mut unavailable = 0;
    let mut graphics_artifacts = 0;
    let mut graphics_unavailable = 0;
    let mut candidate_artifacts = 0;
    let mut candidate_unavailable = 0;
    let mut candidate_cache_hits = 0;
    let mut ownership = claims::Claims::new();
    let source_offset = graphics_keys.len() + candidates.len();
    let total = source_offset + digests.len() + recipes.len();
    let mut local_next = 0;
    loop {
        let range = if let Some(input) = claims.as_deref_mut() {
            ownership.next(input, receipts, &work, total)?
        } else if local_next < total {
            let end = total.min(local_next + sources::CHUNK_SIZE);
            let range = local_next..end;
            local_next = end;
            Some(range)
        } else {
            None
        };
        let Some(range) = range else {
            break;
        };
        let before = events;
        let assigned: Vec<_> = range.collect();
        let graphics_assigned: Vec<_> = assigned
            .iter()
            .copied()
            .filter(|&i| i < graphics_keys.len())
            .collect();
        let workers = graphics::compile(
            root,
            &graphics_keys,
            &graphics_assigned,
            target,
            graphics_device,
            &compiler,
            |event| {
                let (index, input, outcome, fingerprint, detail, files) = match event {
                    graphics::Event::Ready { index, artifact } => {
                        graphics_artifacts += 1;
                        coverage.artifact(
                            "graphics",
                            artifact.request,
                            artifact.source,
                            &artifact.originals,
                            artifact.fingerprint,
                        );
                        (
                            index,
                            artifact.request,
                            "graphics",
                            Some(hex(&artifact.fingerprint)),
                            None,
                            artifact.files,
                        )
                    }
                    graphics::Event::Unavailable {
                        index,
                        request,
                        detail,
                    } => {
                        graphics_unavailable += 1;
                        coverage.unavailable(request, &detail);
                        (
                            index,
                            request,
                            "unavailable",
                            None,
                            Some(detail),
                            Vec::new(),
                        )
                    }
                };
                publish_outcome(
                    root,
                    &work,
                    target,
                    optimize,
                    receipts,
                    index,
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
        for worker in workers {
            compiler
                .merge_prepared(worker)
                .map_err(|e| failure(e.to_string()))?;
        }
        let candidate_assigned: Vec<_> = assigned
            .iter()
            .copied()
            .filter(|&i| i >= graphics_keys.len() && i < source_offset)
            .map(|i| i - graphics_keys.len())
            .collect();
        let prepared = candidates.publish(
            root,
            &candidate_assigned,
            graphics_keys.len(),
            target,
            &mut compiler,
            &mut coverage,
            &work,
            optimize,
            receipts,
        )?;
        candidate_artifacts += prepared.artifacts;
        candidate_unavailable += prepared.unavailable;
        candidate_cache_hits += prepared.warm;
        events += prepared.artifacts + prepared.unavailable;
        publish_coverage(root, &coverage, receipts)?;
        let source_assigned: Vec<_> = assigned
            .iter()
            .copied()
            .filter_map(|i| i.checked_sub(source_offset))
            .collect();
        let sources = sources::compile_filtered(
            root,
            &digests,
            &recipes,
            target,
            compiler.fork_worker(),
            &source_assigned,
            |event| {
                let (index, outcome, fingerprint, detail, files) = match event {
                    sources::Event::Variant { index, artifact } => {
                        let (source, spec) = if let Some(recipe) = recipes.get(index) {
                            recipe.inputs(root, target).map_err(failure)?
                        } else {
                            let source =
                                n::Source::load_original(root, &digests[index - recipes.len()])
                                    .map_err(failure)?;
                            let spec = target.original_specialization(&source).map_err(failure)?;
                            (source, spec)
                        };
                        let files = lookup
                            .prepared_files(&source, &spec)
                            .map_err(|e| failure(e.to_string()))?;
                        if let Some(recipe) = recipes.get(index) {
                            coverage.artifact(
                                "compute",
                                recipe.identity,
                                source.identity(),
                                &graphics::originals(root, &source).map_err(failure)?,
                                artifact.fingerprint,
                            );
                        } else {
                            coverage.source(
                                digests[index - recipes.len()],
                                "compiled",
                                Some(artifact.fingerprint),
                                None,
                            );
                        }
                        artifacts += 1;
                        (
                            index,
                            "compute",
                            Some(hex(&artifact.fingerprint)),
                            None,
                            files,
                        )
                    }
                    sources::Event::Typed { index, source } => {
                        check_input(index, &source, &digests, &recipes)?;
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
                        check_input(index, &source, &digests, &recipes)?;
                        coverage.source(source, "unavailable", None, Some(detail.clone()));
                        (index, "unavailable", None, Some(detail), Vec::new())
                    }
                };
                let input = recipes
                    .get(index)
                    .map_or_else(|| digests[index - recipes.len()], |recipe| recipe.identity);
                publish_outcome(
                    root,
                    &work,
                    target,
                    optimize,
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
        if events - before != assigned.len() {
            return Err(failure(
                "CPU work chunk finished without its exact outcomes",
            ));
        }
        publish_coverage(root, &coverage, receipts)?;
    }
    let complete = coverage.save(root, true)?;
    let report = CpuPreparationReport {
        graphics_unavailable,
        unresolved_declarations: coverage.unresolved(),
        coverage_manifest: complete.0.clone(),
    };
    if events
        != if claims.is_some() {
            ownership.assigned
        } else {
            total
        }
    {
        return Err(failure("CPU preparation outcomes incomplete"));
    }
    write(
        receipts,
        &format!(
            "{{\"kind\":\"done\",{header},\"artifacts\":{artifacts},\"graphics_artifacts\":{graphics_artifacts},\"generic_graphics_artifacts\":0,\"candidate_artifacts\":{candidate_artifacts},\"candidate_cache_hits\":{candidate_cache_hits},\"typed\":{typed},\"unavailable\":{},\"events\":{events},\"declared_programs\":{},\"declared_stages\":{},\"unresolved_declarations\":{},\"whole_title_ready\":false,\"coverage_files\":{}}}",
            unavailable + graphics_unavailable + candidate_unavailable,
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

fn check_input(
    index: usize,
    source: &[u8; 32],
    digests: &[[u8; 32]],
    recipes: &[Recipe],
) -> Result<(), Error> {
    let expected = recipes
        .get(index)
        .map(|recipe| &recipe.identity)
        .or_else(|| {
            index
                .checked_sub(recipes.len())
                .and_then(|i| digests.get(i))
        });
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
