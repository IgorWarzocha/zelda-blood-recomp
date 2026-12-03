//! Cold emission/optimization runs in owned, memory-bounded processes. Warm
//! products and inexpensive source classification stay on the normal workers.
use super::*;
use std::{process::ExitCode, sync::atomic::AtomicBool};

mod process;
mod recipe_claims;
mod worker;
pub(super) use recipe_claims::RecipeClaims;

pub(super) fn worker() -> Option<ExitCode> {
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

pub(super) fn original(
    root: &Path,
    original: sources::Original,
    target: CpuPreparationTarget,
    compiler: &mut n::Compiler,
    cancel: &AtomicBool,
) -> Result<sources::Outcome, String> {
    if !n::uses_external_optimizer() {
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Err("native CPU preparation cancelled".into());
        }
        return sources::compile_one_direct(root, original, target, compiler);
    }
    let source = original.load(root)?;
    let eligibility = match compiler.archive_eligibility(&source) {
        Ok(n::ArchiveEligibility::Typed) => return Ok(sources::Outcome::Typed),
        Ok(eligibility) => eligibility,
        Err(n::CompileFailure::Shader(error)) => {
            return Ok(sources::Outcome::Unavailable(error.to_string()));
        }
        Err(error) => return Err(error.to_string()),
    };
    if target.sampled_limit == 0
        && source
            .analysis()
            .is_ok_and(|analysis| analysis.needs_sampled_descriptors())
    {
        return Ok(sources::Outcome::Typed);
    }
    let spec = target.original_specialization(&source)?;
    if let Some(artifact) = compiler
        .load_prepared(&source, &spec)
        .map_err(|e| e.to_string())?
    {
        return Ok(match eligibility {
            n::ArchiveEligibility::Compute => sources::Outcome::Compute(artifact),
            n::ArchiveEligibility::Graphics => sources::Outcome::Graphics(artifact),
            n::ArchiveEligibility::Typed => unreachable!(),
        });
    }
    let weight = n::cold_source_bytes(&source);
    // The parent's analysis is not needed while a child owns its IR heap.
    drop(source);
    let reply = process::run(root, "original", &original.token(), target, weight, cancel)?;
    if let Some(detail) = reply.strip_prefix("unavailable\t") {
        return Ok(sources::Outcome::Unavailable(decode(detail.trim())?));
    }
    let source = original.load(root)?;
    match eligibility {
        n::ArchiveEligibility::Compute => {
            product(compiler, &source, &spec, &reply).map(sources::Outcome::Compute)
        }
        n::ArchiveEligibility::Graphics => {
            checked_artifact(compiler, &source, &spec, &reply, "graphics\t")
                .map(sources::Outcome::Graphics)
        }
        n::ArchiveEligibility::Typed => unreachable!(),
    }
}

pub(super) fn recipe(
    root: &Path,
    recipe: &Recipe,
    target: CpuPreparationTarget,
    compiler: &mut n::Compiler,
    cancel: &AtomicBool,
    claims: &RecipeClaims,
) -> Result<Arc<n::Artifact>, String> {
    let (source, spec) = recipe.inputs(root, target)?;
    if let Some(artifact) = compiler
        .load_prepared(&source, &spec)
        .map_err(|e| e.to_string())?
    {
        return Ok(artifact);
    }
    if !n::uses_external_optimizer() {
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Err("native CPU preparation cancelled".into());
        }
        return compiler.compile(&source, &spec).map_err(|e| e.to_string());
    }
    let identity = n::compilation_identity(&source, &spec).map_err(|e| e.to_string())?;
    let weight = n::cold_source_bytes(&source);
    drop(source);

    match claims.claim(identity, cancel)? {
        recipe_claims::Claim::Owner => {
            let result = (|| {
                let (source, spec) = recipe.inputs(root, target)?;
                let (request_root, token) = compiler
                    .persist_cold_request(&source, &spec)
                    .map_err(|e| e.to_string())?;
                // The sealed request owns the compile facts while the child holds its IR heap.
                drop(source);
                let reply =
                    process::run(&request_root, "exact", &hex(&token), target, weight, cancel)?;
                let source = n::Source::load_native(root, &recipe.identity)?;
                checked_artifact(compiler, &source, &spec, &reply, "artifact\t")
            })();
            claims.finish(
                identity,
                result
                    .as_ref()
                    .map(|artifact| artifact.fingerprint)
                    .map_err(Clone::clone),
            )?;
            result
        }
        recipe_claims::Claim::Shared(expected) => {
            // Canonical compiler identity does not imply identical request
            // declarations. Rebuild the handoff from this exact recipe.
            let (source, spec) = recipe.inputs(root, target)?;
            let artifact = completed_artifact(compiler, &source, &spec)?;
            if artifact.fingerprint != expected {
                return Err("shared compute artifact fingerprint mismatch".into());
            }
            eprintln!(
                "nvn: native CPU recipe shared compilation_identity={}; checked exact request",
                hex(&identity)
            );
            Ok(artifact)
        }
    }
}

fn product(
    compiler: &mut n::Compiler,
    source: &n::Source,
    spec: &n::Specialization,
    reply: &str,
) -> Result<Arc<n::Artifact>, String> {
    checked_artifact(compiler, source, spec, reply, "compute\t")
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
    if !n::uses_external_optimizer() {
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Err("native CPU preparation cancelled".into());
        }
        compiler
            .compile_retained_source(&source, spec)
            .map_err(|e| e.to_string())?;
        return Ok(GraphicsOutcome::Rebuilt);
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
    if !n::uses_external_optimizer() {
        if cancel.load(std::sync::atomic::Ordering::Acquire) {
            return Err("native CPU preparation cancelled".into());
        }
        compiler
            .compile(&source, &spec)
            .map_err(|e| e.to_string())?;
        return Ok(GraphicsOutcome::Rebuilt);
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
    let reply = process::run(
        &request_root,
        "exact",
        &hex(&token),
        exact_target,
        weight,
        cancel,
    )?;
    let source = request.load_source(root)?;
    checked_artifact(compiler, &source, &spec, &reply, "artifact\t")?;
    Ok(GraphicsOutcome::Rebuilt)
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
