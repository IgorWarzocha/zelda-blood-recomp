//! Cold emission/optimization runs in owned, memory-bounded processes. Warm
//! products and inexpensive source classification stay on the normal workers.
use super::*;
use std::{process::ExitCode, sync::atomic::AtomicBool};

mod admission;
mod live;
mod process;
mod recipe_claims;
mod remote;
mod worker;
pub(in crate::native::replay) use live::{LiveCompiler, LiveProduct};
pub(super) use recipe_claims::RecipeClaims;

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
    live: &mut LiveCompiler,
    compiler: &mut n::Compiler,
    source: &n::Source,
    spec: &n::Specialization,
    cancel: std::sync::Arc<AtomicBool>,
) -> Result<LiveProduct, String> {
    live.compile(compiler, source, spec, cancel, false)
}

pub(in crate::native::replay) fn compile_anticipated(
    live: &mut LiveCompiler,
    compiler: &mut n::Compiler,
    source: &n::Source,
    spec: &n::Specialization,
    cancel: std::sync::Arc<AtomicBool>,
) -> Result<LiveProduct, String> {
    live.compile(compiler, source, spec, cancel, true)
}

pub(super) fn original(
    root: &Path,
    digest: &[u8; 32],
    target: CpuPreparationTarget,
    fault: Option<[u8; 32]>,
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
    let spec = target.original_specialization(&source, fault)?;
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
    let reply = process::run(
        root,
        "original",
        &hex(digest),
        target,
        fault,
        weight,
        cancel,
    )?;
    if let Some(detail) = reply.strip_prefix("unavailable\t") {
        return Ok(sources::Outcome::Unavailable(decode(detail.trim())?));
    }
    let source = n::Source::load_original(root, digest)?;
    product(compiler, &source, &spec, &reply).map(sources::Outcome::Compute)
}

pub(super) fn recipe(
    root: &Path,
    recipe: &native_shader::recipes::Recipe,
    target: CpuPreparationTarget,
    fault: Option<[u8; 32]>,
    compiler: &mut n::Compiler,
    cancel: &AtomicBool,
    claims: &RecipeClaims,
) -> Result<ComputeVariant, String> {
    let (source, spec) = variants::inputs(root, recipe, target, fault)?;
    if let Some(artifact) = compiler
        .load_prepared(&source, &spec)
        .map_err(|e| e.to_string())?
    {
        return Ok(variants::product(&source, &spec, artifact));
    }
    let identity = n::compilation_identity(&source, &spec).map_err(|e| e.to_string())?;
    let weight = n::cold_source_bytes(&source);
    drop(source);
    let file = recipe.file().map_err(|e| format!("{e:?}"))?;
    let token = file.to_str().ok_or("native recipe path encoding")?;
    match claims.claim(identity, cancel)? {
        recipe_claims::Claim::Owner => {
            let result = (|| {
                let reply = process::run(root, "recipe", token, target, fault, weight, cancel)?;
                let (source, spec) = variants::inputs(root, recipe, target, fault)?;
                product(compiler, &source, &spec, &reply)
            })();
            claims.finish(
                identity,
                result
                    .as_ref()
                    .map(|variant| variant.artifact.fingerprint)
                    .map_err(Clone::clone),
            )?;
            result
        }
        recipe_claims::Claim::Shared(expected) => {
            // Canonical compiler identity does not imply identical request
            // declarations. Rebuild the handoff from this exact recipe.
            let (source, spec) = variants::inputs(root, recipe, target, fault)?;
            let artifact = completed_artifact(compiler, &source, &spec)?;
            if artifact.fingerprint != expected {
                return Err("shared compute artifact fingerprint mismatch".into());
            }
            eprintln!(
                "nvn: native CPU recipe shared token={token} compilation_identity={}; checked exact request",
                hex(&identity)
            );
            Ok(variants::product(&source, &spec, artifact))
        }
    }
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
    let artifact = completed_artifact(compiler, source, spec)?;
    if hex(&artifact.fingerprint) != expected {
        return Err("compiler job artifact fingerprint mismatch".into());
    }
    Ok(artifact)
}

fn completed_artifact(
    compiler: &mut n::Compiler,
    source: &n::Source,
    spec: &n::Specialization,
) -> Result<std::sync::Arc<n::Artifact>, String> {
    compiler
        .load_prepared(source, spec)
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "compiler job returned without complete persisted artifact".into())
}

pub(super) enum GraphicsOutcome {
    Warm,
    Rebuilt,
    Shared,
}

pub(super) fn asset_candidate(
    source: n::Source,
    spec: &n::Specialization,
    target: CpuPreparationTarget,
    compiler: &mut n::Compiler,
    cancel: &AtomicBool,
) -> Result<GraphicsOutcome, String> {
    if compiler
        .load_prepared(&source, spec)
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return Ok(GraphicsOutcome::Warm);
    }
    let weight = n::cold_source_bytes(&source);
    let (root, token) = compiler
        .persist_candidate_request(&source, spec)
        .map_err(|e| e.to_string())?;
    drop(source);
    let exact_target = CpuPreparationTarget {
        compute_subgroup_size: spec.subgroup_size,
        ..target
    };
    let reply = process::run(
        &root,
        "candidate",
        &hex(&token),
        exact_target,
        None,
        weight,
        cancel,
    )?;
    let source = n::ColdRequest::load_candidate(&root, &token)?.load_source(&root)?;
    checked_artifact(compiler, &source, spec, &reply, "artifact\t")?;
    Ok(GraphicsOutcome::Rebuilt)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn graphics(
    root: &Path,
    request: &n::GraphicsRequest,
    source: n::Source,
    spec: n::Specialization,
    target: CpuPreparationTarget,
    compiler: &mut n::Compiler,
    cancel: &AtomicBool,
    claimed: &std::sync::Mutex<HashSet<[u8; 32]>>,
) -> Result<GraphicsOutcome, String> {
    if source.info().map_err(|e| e.to_string())?.stage == n::Stage::Compute {
        return Err("compute source in native graphics request".into());
    }
    if compiler
        .load_prepared(&source, &spec)
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return Ok(GraphicsOutcome::Warm);
    }
    let identity = n::compilation_identity(&source, &spec).map_err(|e| e.to_string())?;
    if !claimed
        .lock()
        .map_err(|_| "graphics compile claims poisoned")?
        .insert(identity)
    {
        // The session joins every owner before publishing completion. A failed
        // owner cancels the session, including its equivalent retained requests.
        return Ok(GraphicsOutcome::Shared);
    }
    let weight = n::cold_source_bytes(&source);
    let (request_root, token) = compiler
        .persist_cold_request(&source, &spec)
        .map_err(|e| e.to_string())?;
    drop(source);
    let exact_target = CpuPreparationTarget {
        compute_subgroup_size: spec.subgroup_size,
        ..target
    };
    // Startup/headless owners can wait for independently completing workers.
    // Replay's LiveCompiler instead retains a nonblocking request in its owned
    // supervisor and returns the renderer so that prefix retirement can run.
    let reply = process::run(
        &request_root,
        "exact",
        &hex(&token),
        exact_target,
        None,
        weight,
        cancel,
    )?;
    let source = request.load_source(root)?;
    checked_artifact(compiler, &source, &spec, &reply, "artifact\t")?;
    Ok(GraphicsOutcome::Rebuilt)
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
