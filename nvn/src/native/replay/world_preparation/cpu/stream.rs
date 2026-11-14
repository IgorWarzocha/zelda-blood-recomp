//! Per-product publication from the normal complete production work list.
use super::*;
use std::{fs, io::BufRead, path::PathBuf};

pub fn stream_native_cpu(
    root: &Path,
    scope: NativePreparationScope,
    target: CpuPreparationTarget,
    fault_source: Option<[u8; 32]>,
    claims: &mut dyn BufRead,
    receipts: &mut dyn Write,
) -> Result<CpuPreparationReport, Error> {
    let started = Instant::now();
    let digests = scope.digests(root)?;
    let recipes = match &scope {
        NativePreparationScope::Archive => native_shader::recipes::Recipes::open(root)?,
        NativePreparationScope::Known { recipe_files } => {
            native_shader::recipes::Recipes::open_selected(root, recipe_files)?
        }
    }
    .take_pending();
    let work = work_identity(root, &digests, &recipes)?;
    let optimize = u8::from(n::optimization_enabled().map_err(|e| failure(e.to_string()))?);
    let header = format!(
        "\"version\":2,\"compiler\":{},\"work\":{},\"optimize\":{optimize},\"policy\":\"chunks\",\"chunk_size\":{},\"sources\":{},\"recipes\":{}",
        string(n::compiler_identity()),
        string(&work),
        sources::CHUNK_SIZE,
        digests.len(),
        recipes.len()
    );
    if matches!(scope, NativePreparationScope::Archive) {
        inventory(root, receipts)?;
    }
    write(
        receipts,
        &format!("{{\"kind\":\"inventory\",{header},\"files\":[]}}"),
    )?;
    let mut compiler = n::Compiler::default();
    compiler.set_directory(root);
    let mut lookup = compiler.fork_worker();
    let mut artifacts = 0;
    let mut events = 0;
    let mut typed = 0;
    let mut unavailable = 0;
    let mut ownership = claims::Claims::new();
    while let Some(range) =
        ownership.next(claims, receipts, &work, digests.len() + recipes.len())?
    {
        let before = events;
        let assigned: Vec<_> = range.collect();
        let sources = sources::compile_filtered(
            root,
            &digests,
            &recipes,
            target,
            fault_source,
            compiler.fork_worker(),
            &assigned,
            |event| {
                let (index, outcome, fingerprint, detail, files) = match event {
                    sources::Event::Variant { index, variant } => {
                        let (source, spec) = if let Some(recipe) = recipes.get(index) {
                            variants::inputs(root, recipe, target, fault_source).map_err(failure)?
                        } else {
                            (
                                n::Source::load_original(root, &digests[index - recipes.len()])
                                    .map_err(failure)?,
                                target.source_specialization(),
                            )
                        };
                        let files = lookup
                            .prepared_files(&source, &spec)
                            .map_err(|e| failure(e.to_string()))?;
                        artifacts += 1;
                        (
                            index,
                            "compute",
                            Some(hex(&variant.artifact.fingerprint)),
                            None,
                            files,
                        )
                    }
                    sources::Event::Typed { index, source } => {
                        check_input(index, &source, &digests, &recipes)?;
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
                        (index, "unavailable", None, Some(detail), Vec::new())
                    }
                    sources::Event::Progress(_) => return Ok(()),
                };
                let input = recipes
                    .get(index)
                    .map_or_else(|| digests[index - recipes.len()], |recipe| recipe.identity);
                let json = format!(
                    "{{\"kind\":\"job\",\"index\":{index},\"source\":{},\"outcome\":{},\"fingerprint\":{},\"detail\":{},\"files\":{}}}",
                    string(&hex(&input)),
                    string(outcome),
                    fingerprint.as_deref().map_or_else(|| "null".into(), string),
                    detail.as_deref().map_or_else(|| "null".into(), string),
                    file_list(&files)?
                );
                let journal = root
                    .join("native-preparation-outcomes")
                    .join(n::compiler_identity())
                    .join(format!(
                        "{work}-{optimize}-{}-{}-{}-{}-{}",
                        target.compute_subgroup_size,
                        u8::from(target.dynamic_texture_offsets),
                        u8::from(target.cooperative_matrix),
                        u8::from(target.preserved_float16),
                        u8::from(target.denorm_flush_32)
                    ))
                    .join(format!("{index}.json"));
                n::publish_preparation_record(&journal, json.as_bytes()).map_err(failure)?;
                write(receipts, &json)?;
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
    }
    let eligibility = compiler.archive_progress();
    let report = CpuPreparationReport {
        sources: digests.len(),
        typed_recipes: recipes.len(),
        compute_artifacts: artifacts,
        live_typed_specializations: typed,
        unavailable,
        eligibility_hits: eligibility.cache_hits,
        analyzed: eligibility.analyzed,
        elapsed_ms: started.elapsed().as_millis(),
    };
    if events != ownership.assigned {
        return Err(failure("CPU preparation outcomes incomplete"));
    }
    write(
        receipts,
        &format!(
            "{{\"kind\":\"done\",{header},\"artifacts\":{artifacts},\"typed\":{typed},\"unavailable\":{unavailable},\"events\":{events}}}"
        ),
    )?;
    eprintln!(
        "nvn: streamed native CPU preparation complete {report:?}; per-product checksummed store and durable outcomes, no Vulkan initialization"
    );
    Ok(report)
}

fn inventory(root: &Path, receipts: &mut dyn Write) -> Result<(), Error> {
    let mut batch = Vec::new();
    add(
        root,
        root.join("native-programs.inventory"),
        &mut batch,
        receipts,
    )?;
    for directory in ["originals", "provenance", "native-direct"] {
        let base = root.join(directory);
        if !base.exists() {
            continue;
        }
        let mut pending = vec![base];
        while let Some(directory) = pending.pop() {
            for entry in fs::read_dir(directory).map_err(|e| failure(e.to_string()))? {
                let entry = entry.map_err(|e| failure(e.to_string()))?;
                let kind = entry.file_type().map_err(|e| failure(e.to_string()))?;
                if kind.is_symlink() {
                    return Err(failure("source inventory contains a symlink"));
                }
                if kind.is_dir() {
                    pending.push(entry.path());
                } else if kind.is_file() && entry.path().extension().is_none_or(|e| e != "tmp") {
                    add(root, entry.path(), &mut batch, receipts)?;
                }
            }
        }
    }
    flush(&mut batch, receipts)
}

fn check_input(
    index: usize,
    source: &[u8; 32],
    digests: &[[u8; 32]],
    recipes: &[native_shader::recipes::Recipe],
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

fn add(
    root: &Path,
    path: PathBuf,
    batch: &mut Vec<(PathBuf, [u8; 32])>,
    receipts: &mut dyn Write,
) -> Result<(), Error> {
    let data = fs::read(&path).map_err(|e| failure(format!("{}: {e}", path.display())))?;
    let relative = path
        .strip_prefix(root)
        .map_err(|e| failure(e.to_string()))?
        .to_owned();
    batch.push((relative, n::preparation_digest(&data)));
    if batch.len() == 256 {
        flush(batch, receipts)?;
    }
    Ok(())
}

fn flush(batch: &mut Vec<(PathBuf, [u8; 32])>, receipts: &mut dyn Write) -> Result<(), Error> {
    if !batch.is_empty() {
        write(
            receipts,
            &format!(
                "{{\"kind\":\"inventory-files\",\"files\":{}}}",
                file_list(batch)?
            ),
        )?;
        batch.clear();
    }
    Ok(())
}

fn file_list(files: &[(PathBuf, [u8; 32])]) -> Result<String, Error> {
    let mut json = Vec::with_capacity(files.len());
    for (path, sha) in files {
        let path = path
            .to_str()
            .ok_or_else(|| failure("non-UTF8 preparation path"))?;
        json.push(format!(
            "{{\"path\":{},\"sha256\":{}}}",
            string(path),
            string(&hex(sha))
        ));
    }
    Ok(format!("[{}]", json.join(",")))
}

fn write(receipts: &mut dyn Write, json: &str) -> Result<(), Error> {
    writeln!(receipts, "{json}")
        .and_then(|()| receipts.flush())
        .map_err(|e| failure(e.to_string()))
}

fn string(value: &str) -> String {
    let mut out = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c < ' ' => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn failure(detail: impl Into<String>) -> Error {
    Error::Unsupported(detail.into())
}
