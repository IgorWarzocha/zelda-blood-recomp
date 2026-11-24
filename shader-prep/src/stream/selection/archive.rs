//! Checked archive declarations are the automatic work roster, not graphics history.
use super::*;

pub(crate) fn plan_archive(
    root: &Path,
    romfs: &Path,
    target: CpuPreparationTarget,
) -> Result<(), Error> {
    let cache = root.parent().ok_or("missing archive profile cache")?;
    // This owner verifies the saved plan against the actual RomFS backing and
    // discovers from the image only when those immutable declarations changed.
    discovery::prepare_shader_sources_with_assets(romfs, cache, &mut |_, _| Ok(()))?;
    let inventory = shader::archive::SourceInventory::load_native(root).map_err(|e| e.0)?;
    let mut seen = HashSet::new();
    let mut roster = Vec::new();
    let stages = inventory
        .programs
        .iter()
        .flat_map(|program| &program.stages);
    // Source-eligible compute can become executable without runtime bindings.
    // All remaining stage declarations follow in their original owner order.
    for stage in stages
        .clone()
        .filter(|stage| stage.stage == shader::Stage::Compute)
        .chain(stages.filter(|stage| stage.stage != shader::Stage::Compute))
    {
        if seen.insert(stage.source) {
            roster.push(stage.source);
        }
    }
    if roster.is_empty() {
        return Err("checked archive has no shader source declarations".into());
    }
    let mut identities = b"NVN-ARCHIVE-SOURCE-ROSTER-1".to_vec();
    identities.extend(roster.iter().flatten());
    let roster_id = hex(&n::preparation_digest(&identities));
    let mut output = std::io::BufWriter::new(std::io::stdout().lock());
    write(
        &mut output,
        &format!(
            "{{\"archive_roster\":{},\"sources\":{},\"programs\":{}}}",
            string(&roster_id),
            roster.len(),
            inventory.programs.len(),
        ),
    )?;
    let mut compiler = n::Compiler::default();
    compiler.set_directory(root);
    for (index, digest) in roster.into_iter().enumerate() {
        let request = format!("original\t{}", hex(&digest));
        let row = admit(root, digest, target, &mut compiler).unwrap_or_else(|error| {
            format!("\"state\":\"unavailable\",\"detail\":{}", string(&error))
        });
        write(
            &mut output,
            &format!(
                "{{\"index\":{index},\"request\":{},{row}}}",
                string(&request)
            ),
        )?;
    }
    Ok(())
}

fn owner(digest: &[u8; 32]) -> [u8; 32] {
    let mut key = b"NVN-ARCHIVE-SOURCE-JOB-1".to_vec();
    key.extend(digest);
    n::preparation_digest(&key)
}

fn typed(compiler: &n::Compiler, source: &n::Source) -> Result<String, Error> {
    let files = compiler
        .prepared_eligibility_files(source)
        .map_err(|e| e.to_string())?;
    if files.is_empty() {
        return Err("archive typed source has no checked eligibility receipt".into());
    }
    Ok(format!(
        "\"state\":\"typed\",\"files\":{}",
        file_list(&files)?
    ))
}

fn admit(
    root: &Path,
    digest: [u8; 32],
    target: CpuPreparationTarget,
    compiler: &mut n::Compiler,
) -> Result<String, Error> {
    let source = n::Source::load_original(root, &digest)?;
    let identity = hex(&digest);
    let head = format!(
        "\"canonical\":{},\"source\":{}",
        string(&hex(&owner(&digest))),
        string(&identity)
    );
    let state = match compiler.retained_archive_eligibility(&source) {
        Some(n::ArchiveEligibility::Typed) => Some(typed(compiler, &source)?),
        Some(n::ArchiveEligibility::Compute) => {
            let spec = target.original_specialization(&source)?;
            compiler
                .load_prepared(&source, &spec)
                .map_err(|e| e.to_string())?
                .map(|artifact| {
                    product(compiler, &source, &spec, &artifact.fingerprint)
                        .map(|p| format!("\"state\":\"warm\",{p}"))
                })
                .transpose()?
        }
        None => None,
    };
    Ok(match state {
        Some(state) => format!("{head},{state}"),
        None => format!("{head},\"state\":\"cold\",\"inputs\":[\"originals/{identity}.source\"]"),
    })
}

pub(super) fn compile(
    root: &Path,
    digest: [u8; 32],
    canonical: [u8; 32],
    target: CpuPreparationTarget,
    compiler: &mut n::Compiler,
    cancel: &AtomicBool,
) -> Result<String, Error> {
    if owner(&digest) != canonical {
        return Err("packet differs from its archive source owner".into());
    }
    match isolated::original(root, &digest, target, compiler, cancel)? {
        sources::Outcome::Compute(artifact) => {
            let source = n::Source::load_original(root, &digest)?;
            let spec = target.original_specialization(&source)?;
            product(compiler, &source, &spec, &artifact.fingerprint)
                .map(|p| format!("\"state\":\"ready\",{p}"))
        }
        sources::Outcome::Typed => typed(compiler, &n::Source::load_original(root, &digest)?),
        sources::Outcome::Unavailable(error) => Err(error),
    }
}
