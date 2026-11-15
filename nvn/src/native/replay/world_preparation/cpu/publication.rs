//! Checksummed offline inventory publication and JSON receipts.
use super::stream::failure;
use super::*;
use std::{fs, path::PathBuf};

pub(super) fn inventory(root: &Path, receipts: &mut dyn Write) -> Result<(), Error> {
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

pub(super) fn add(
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

pub(super) fn file_list(files: &[(PathBuf, [u8; 32])]) -> Result<String, Error> {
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

pub(super) fn write(receipts: &mut dyn Write, json: &str) -> Result<(), Error> {
    writeln!(receipts, "{json}")
        .and_then(|()| receipts.flush())
        .map_err(|e| failure(e.to_string()))
}

pub(super) fn string(value: &str) -> String {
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

#[allow(clippy::too_many_arguments)]
pub(super) fn publish_outcome(
    root: &Path,
    work: &str,
    target: CpuPreparationTarget,
    optimize: u8,
    receipts: &mut dyn Write,
    index: usize,
    input: &[u8; 32],
    outcome: &str,
    fingerprint: Option<&str>,
    detail: Option<&str>,
    files: &[(PathBuf, [u8; 32])],
) -> Result<(), Error> {
    let json = format!(
        "{{\"kind\":\"job\",\"index\":{index},\"source\":{},\"outcome\":{},\"fingerprint\":{},\"detail\":{},\"files\":{}}}",
        string(&hex(input)),
        string(outcome),
        fingerprint.map_or_else(|| "null".into(), string),
        detail.map_or_else(|| "null".into(), string),
        file_list(files)?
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
    write(receipts, &json)
}

pub(super) fn publish_coverage(
    root: &Path,
    coverage: &super::coverage::Coverage,
    receipts: &mut dyn Write,
) -> Result<(), Error> {
    write(
        receipts,
        &format!(
            "{{\"kind\":\"coverage\",\"declared_programs\":{},\"declared_stages\":{},\"unresolved_declarations\":{},\"whole_title_ready\":false,\"files\":{}}}",
            coverage.programs(),
            coverage.stages(),
            coverage.unresolved(),
            file_list(&[coverage.save(root, false)?])?
        ),
    )
}
