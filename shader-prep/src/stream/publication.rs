//! Checksummed offline inventory publication and JSON receipts.
use super::failure;
use super::*;
use std::path::PathBuf;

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
    write(receipts, &json)
}

pub(super) fn publish_coverage(
    coverage: &super::coverage::Coverage,
    receipts: &mut dyn Write,
) -> Result<(), Error> {
    write(
        receipts,
        &format!(
            "{{\"kind\":\"coverage\",\"declared_programs\":{},\"declared_stages\":{},\"unresolved_declarations\":{},\"whole_title_ready\":false,\"files\":[]}}",
            coverage.programs(),
            coverage.stages(),
            coverage.unresolved()
        ),
    )
}
