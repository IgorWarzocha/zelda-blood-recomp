//! Checked archive declarations are the automatic work roster, not graphics history.
use super::*;
use std::collections::BTreeMap;

fn stage_name(stage: shader::Stage) -> &'static str {
    match stage {
        shader::Stage::Vertex => "vertex",
        shader::Stage::TessControl => "tess_control",
        shader::Stage::TessEval => "tess_eval",
        shader::Stage::Geometry => "geometry",
        shader::Stage::Fragment => "fragment",
        shader::Stage::Compute => "compute",
        shader::Stage::Task => "task",
        shader::Stage::Mesh => "mesh",
    }
}

#[derive(Default, serde::Serialize)]
struct StageCount {
    declarations: usize,
    sources: usize,
}

pub(crate) fn plan_archive(
    root: &Path,
    romfs: &Path,
    evidence: &Path,
    target: CpuPreparationTarget,
    device: graphics::Device,
) -> Result<(), Error> {
    let cache = root.parent().ok_or("missing archive profile cache")?;
    // This owner verifies the saved plan against the actual RomFS backing and
    // discovers from the image only when those immutable declarations changed.
    let assets = discovery::prepare_shader_sources_with_assets(romfs, cache, &mut |_, _| Ok(()))?;
    let inventory = shader::archive::SourceInventory::load_native(root).map_err(|e| e.0)?;
    let mut seen = HashMap::new();
    let mut roster = Vec::new();
    let mut counts = BTreeMap::<_, StageCount>::new();
    // Source-eligible compute can become executable without runtime bindings.
    // All remaining stage declarations follow in their original owner order.
    for compute in [true, false] {
        for stage in inventory
            .programs
            .iter()
            .flat_map(|program| &program.stages)
        {
            if (stage.stage == shader::Stage::Compute) != compute {
                continue;
            }
            let count = counts.entry(stage_name(stage.stage)).or_default();
            count.declarations += 1;
            match seen.entry(stage.source) {
                std::collections::hash_map::Entry::Vacant(entry) => {
                    entry.insert(stage.stage);
                    count.sources += 1;
                    roster.push((stage.source, stage.stage));
                }
                std::collections::hash_map::Entry::Occupied(entry)
                    if *entry.get() != stage.stage =>
                {
                    return Err("archive source has conflicting stage declarations".into());
                }
                _ => {}
            }
        }
    }
    let compute = counts.get("compute").map_or(0, |count| count.sources);
    if roster.is_empty() {
        return Err("checked archive has no shader source declarations".into());
    }
    let mut identities = b"NVN-ARCHIVE-SOURCE-ROSTER-2".to_vec();
    identities.extend(assets.identity);
    identities.extend(roster.iter().flat_map(|(source, _)| source));
    let roster_id = hex(&n::preparation_digest(&identities));
    let mut output = std::io::BufWriter::new(std::io::stdout().lock());
    receipt::write(
        &mut output,
        &serde_json::json!({
            "archive_roster": roster_id,
            "sources": roster.len(),
            "programs": inventory.programs.len(),
            "stages": counts,
        }),
    )?;
    let mut compiler = n::Compiler::default();
    compiler.set_directory(root);
    let mut index = 0;
    let original = |output: &mut dyn Write,
                    compiler: &mut n::Compiler,
                    index,
                    (digest, stage): ([u8; 32], shader::Stage)| {
        let request = format!("original\t{}", hex(&digest));
        let (owner, state) = match admit(root, digest, target, compiler) {
            Ok((owner, state)) => (Some(owner), state),
            Err(detail) => (None, State::Unavailable { detail }),
        };
        receipt::write(
            output,
            &Plan {
                index,
                request: Some(request),
                archive_stage: Some(stage_name(stage)),
                owner,
                candidate: None,
                state,
            },
        )
    };
    for &source in &roster[..compute] {
        original(&mut output, &mut compiler, index, source)?;
        index += 1;
    }
    // Source workers can compile the first ready compute jobs while the desktop
    // derives vertex variants from the checked model/material/format owners.
    use crate::stream::candidates::Candidates;
    let candidates = Candidates::new(root, Some(assets), target, Some(device), |_, _| Ok(()))?;
    n::publish_preparation_record(evidence, candidates.metadata().as_bytes())
        .map_err(|e| e.to_string())?;
    let mut asset_roster = Vec::new();
    candidates.work_bytes(&mut asset_roster);
    let asset_roster = hex(&n::preparation_digest(&asset_roster));
    receipt::write(
        &mut output,
        &serde_json::json!({
            "asset_candidates": candidates.len(),
            "asset_roster": asset_roster,
        }),
    )?;
    candidates.selected(root, &mut output, &mut compiler, index)?;
    index += candidates.len();
    for &source in &roster[compute..] {
        original(&mut output, &mut compiler, index, source)?;
        index += 1;
    }
    Ok(())
}

fn owner(digest: &[u8; 32]) -> [u8; 32] {
    let mut key = b"NVN-ARCHIVE-SOURCE-JOB-1".to_vec();
    key.extend(digest);
    n::preparation_digest(&key)
}

fn typed(compiler: &n::Compiler, source: &n::Source) -> Result<State, Error> {
    let files = compiler
        .prepared_eligibility_files(source)
        .map_err(|e| e.to_string())?;
    if files.is_empty() {
        return Err("archive typed source has no checked eligibility receipt".into());
    }
    Ok(State::Typed {
        files: receipt::files(files)?,
    })
}

pub(super) fn admit(
    root: &Path,
    digest: [u8; 32],
    target: CpuPreparationTarget,
    compiler: &mut n::Compiler,
) -> Result<(Owner, State), Error> {
    let source = n::Source::load_original(root, &digest)?;
    if source.task().is_some() {
        return Err(
            "detached archive mesh packet has no checked Task; use the original-pair stage pass"
                .into(),
        );
    }
    let identity = hex(&digest);
    let canonical = hex(&owner(&digest));
    let state = match compiler.retained_archive_eligibility(&source) {
        Some(n::ArchiveEligibility::Typed) => Some(typed(compiler, &source)?),
        Some(n::ArchiveEligibility::Compute | n::ArchiveEligibility::Graphics) => {
            if target.sampled_limit == 0
                && source
                    .analysis()
                    .is_ok_and(|analysis| analysis.needs_sampled_descriptors())
            {
                Some(typed(compiler, &source)?)
            } else {
                let spec = target.original_specialization(&source)?;
                compiler
                    .load_prepared(&source, &spec)
                    .map_err(|e| e.to_string())?
                    .map(|artifact| {
                        product(compiler, &source, &spec, &artifact.fingerprint).map(State::Warm)
                    })
                    .transpose()?
            }
        }
        None => None,
    };
    let state = state.unwrap_or_else(|| State::Cold {
        inputs: vec![format!("originals/{identity}.source")],
    });
    Ok((
        Owner {
            canonical,
            source: identity,
        },
        state,
    ))
}

pub(super) fn compile(
    root: &Path,
    digest: [u8; 32],
    canonical: [u8; 32],
    target: CpuPreparationTarget,
    compiler: &mut n::Compiler,
    cancel: &AtomicBool,
) -> Result<State, Error> {
    if owner(&digest) != canonical {
        return Err("packet differs from its archive source owner".into());
    }
    match isolated::original(
        root,
        sources::Original { digest, pair: None },
        target,
        compiler,
        cancel,
    )? {
        sources::Outcome::Compute(artifact) | sources::Outcome::Graphics(artifact) => {
            let source = n::Source::load_original(root, &digest)?;
            let spec = target.original_specialization(&source)?;
            product(compiler, &source, &spec, &artifact.fingerprint).map(State::Ready)
        }
        sources::Outcome::Typed => typed(compiler, &n::Source::load_original(root, &digest)?),
        sources::Outcome::Unavailable(error) => Err(error),
    }
}
