//! Cold emission/optimization runs in owned, memory-bounded processes. Warm
//! products and inexpensive source classification stay on the normal workers.
use super::*;
use std::{process::ExitCode, sync::atomic::AtomicBool};

mod process;
mod remote;
mod worker;

pub(in crate::native::replay) fn live_compilation_is_local() -> bool {
    remote_directory().is_none()
}

fn remote_directory() -> Option<std::path::PathBuf> {
    std::env::var_os("ZELDA_NATIVE_PREP_STREAM").map(std::path::PathBuf::from)
}

pub fn native_preparation_worker() -> Option<ExitCode> {
    if std::env::args_os().nth(1)?.to_str()? != "--native-preparation-job" {
        return None;
    }
    Some(match worker::run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("native preparation job failed: {error}");
            println!("failed\t{}", hex(bounded_detail(&error).as_bytes()));
            ExitCode::FAILURE
        }
    })
}

pub(in crate::native::replay) fn compile_live(
    compiler: &mut n::Compiler,
    source: &n::Source,
    spec: &n::Specialization,
    cancel: &AtomicBool,
) -> Result<std::sync::Arc<n::Artifact>, String> {
    compiler
        .remember_live_request(source, spec)
        .map_err(|e| e.to_string())?;
    if let Some(artifact) = compiler
        .load_prepared(source, spec)
        .map_err(|e| e.to_string())?
    {
        return Ok(artifact);
    }
    let (root, request) = compiler
        .persist_cold_request(source, spec)
        .map_err(|e| e.to_string())?;
    let target = CpuPreparationTarget {
        compute_subgroup_size: spec.subgroup_size,
        dynamic_texture_offsets: spec.dynamic_texture_offsets,
        cooperative_matrix: spec.cooperative_matrix,
    };
    let weight = n::cold_source_bytes(source);
    let reply = if let Some(directory) = remote_directory() {
        remote::run(
            Path::new(&directory),
            &root,
            &request,
            target,
            weight,
            cancel,
        )?
    } else {
        eprintln!(
            "nvn: native cold CPU locality=desktop reason=no-server-session; immediate bounded admission, no replay retirement wait"
        );
        process::run_live(&root, &hex(&request), target, weight, cancel)?
    };
    checked_artifact(compiler, source, spec, &reply, "artifact\t")
}

pub(super) fn original(
    root: &Path,
    digest: &[u8; 32],
    target: CpuPreparationTarget,
    compiler: &mut n::Compiler,
    cancel: &AtomicBool,
) -> Result<sources::Outcome, String> {
    let source = n::Source::load_original(root, digest)?;
    match compiler.archive_eligibility(&source) {
        Ok(n::ArchiveEligibility::Typed) => return Ok(sources::Outcome::Typed),
        Ok(n::ArchiveEligibility::Compute) => (),
        Err(n::CompileFailure::Shader(error)) => {
            return Ok(sources::Outcome::Unavailable(error.to_string()));
        }
        Err(error) => return Err(error.to_string()),
    }
    let spec = target.source_specialization();
    if let Some(artifact) = compiler
        .load_prepared(&source, &spec)
        .map_err(|e| e.to_string())?
    {
        return Ok(sources::Outcome::Compute(variants::product(
            &source, &spec, artifact,
        )));
    }
    let weight = source.code().len();
    // The parent's analysis is not needed while a child owns its IR heap.
    drop(source);
    let reply = process::run(root, "original", &hex(digest), target, None, weight, cancel)?;
    if let Some(detail) = reply.strip_prefix("unavailable\t") {
        return Ok(sources::Outcome::Unavailable(decode(detail.trim())?));
    }
    let source = n::Source::load_original(root, digest)?;
    product(compiler, &source, &spec, &reply).map(sources::Outcome::Compute)
}

pub(super) fn recipe(
    root: &Path,
    index: usize,
    recipe: &native_shader::recipes::Recipe,
    target: CpuPreparationTarget,
    fault: Option<[u8; 32]>,
    compiler: &mut n::Compiler,
    cancel: &AtomicBool,
) -> Result<ComputeVariant, String> {
    let (source, spec) = variants::inputs(root, recipe, target, fault)?;
    if let Some(artifact) = compiler
        .load_prepared(&source, &spec)
        .map_err(|e| e.to_string())?
    {
        return Ok(variants::product(&source, &spec, artifact));
    }
    let weight = source.code().len();
    drop(source);
    let reply = process::run(
        root,
        "recipe",
        &index.to_string(),
        target,
        fault,
        weight,
        cancel,
    )?;
    let (source, spec) = variants::inputs(root, recipe, target, fault)?;
    product(compiler, &source, &spec, &reply)
}

fn product(
    compiler: &mut n::Compiler,
    source: &n::Source,
    spec: &n::Specialization,
    reply: &str,
) -> Result<ComputeVariant, String> {
    let artifact = checked_artifact(compiler, source, spec, reply, "compute\t")?;
    Ok(variants::product(source, spec, artifact))
}

fn checked_artifact(
    compiler: &mut n::Compiler,
    source: &n::Source,
    spec: &n::Specialization,
    reply: &str,
    prefix: &str,
) -> Result<std::sync::Arc<n::Artifact>, String> {
    let expected = reply
        .strip_prefix(prefix)
        .ok_or("invalid compiler job response")?
        .trim();
    let artifact = compiler
        .load_prepared(source, spec)
        .map_err(|e| e.to_string())?
        .ok_or("compiler job returned without complete persisted artifact")?;
    if hex(&artifact.fingerprint) != expected {
        return Err("compiler job artifact fingerprint mismatch".into());
    }
    Ok(artifact)
}

pub(super) fn graphics(
    root: &Path,
    request: &n::GraphicsRequest,
    target: CpuPreparationTarget,
    subgroup_size: u32,
    compiler: &mut n::Compiler,
    cancel: &AtomicBool,
) -> Result<bool, String> {
    let source = request.load_source(root)?;
    if source.info().map_err(|e| e.to_string())?.stage == n::Stage::Compute {
        return Err("compute source in native graphics request".into());
    }
    let spec = request.for_device(
        subgroup_size,
        target.dynamic_texture_offsets,
        target.cooperative_matrix,
    );
    if compiler
        .load_prepared(&source, &spec)
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return Ok(false);
    }
    let weight = source.code().len();
    drop(source);
    let token = format!("{}:{subgroup_size}", hex(&request.identity));
    let reply = process::run(root, "graphics", &token, target, None, weight, cancel)?;
    let source = request.load_source(root)?;
    checked_artifact(compiler, &source, &spec, &reply, "artifact\t")?;
    Ok(true)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn bounded_detail(text: &str) -> String {
    let mut detail: String = text.chars().take(4096).collect();
    if detail.len() < text.len() {
        detail.push_str(" [diagnostic truncated; full stderr retained]");
    }
    detail
}

fn decode(text: &str) -> Result<String, String> {
    String::from_utf8(decode_bytes(text)?).map_err(|e| e.to_string())
}

fn decode_bytes(text: &str) -> Result<Vec<u8>, String> {
    if text.len() % 2 != 0 || !text.is_ascii() {
        return Err("invalid compiler job diagnostic".into());
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())
}
