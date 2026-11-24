//! Checksummed offline inventory publication and JSON receipts.
use super::failure;
use super::*;
use std::path::PathBuf;

pub(super) fn inventory(
    root: &Path,
    digests: &[[u8; 32]],
    recipes: &[Recipe],
    graphics: &[[u8; 32]],
    receipts: &mut dyn Write,
) -> Result<(), Error> {
    super::input_inventory::publish(root, digests, recipes, graphics, receipts)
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
            "{work}-1-{}-{}-{}-{}-{}-{}-{}-{}",
            "native",
            target.compute_subgroup_size,
            u8::from(target.dynamic_texture_offsets),
            u8::from(target.cooperative_matrix),
            u8::from(target.preserved_float16),
            u8::from(target.denorm_flush_32),
            u8::from(target.vulkan_memory_model),
            target.shader_fma.bits()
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
