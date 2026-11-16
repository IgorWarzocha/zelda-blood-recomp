//! Speculation probes memory once and never retries an allocator failure.
use super::*;

pub(in crate::native::replay::world_preparation) enum PredictionOutcome {
    Warm,
    Compiled,
    Deferred,
}

pub(in crate::native::replay::world_preparation) fn predict(
    source: &n::Source,
    spec: &n::Specialization,
    compiler: &mut n::Compiler,
    cancel: &AtomicBool,
    runtime_cancel: &AtomicBool,
) -> Result<PredictionOutcome, String> {
    if compiler
        .load_prepared(source, spec)
        .map_err(|e| e.to_string())?
        .is_some()
    {
        return Ok(PredictionOutcome::Warm);
    }
    let (root, token) = compiler
        .persist_candidate_request(source, spec)
        .map_err(|e| e.to_string())?;
    let target = CpuPreparationTarget {
        compute_subgroup_size: spec.subgroup_size,
        dynamic_texture_offsets: spec.dynamic_texture_offsets,
        cooperative_matrix: spec.cooperative_matrix,
        preserved_float16: spec.preserved_float16,
        denorm_flush_32: spec.denorm_flush_32,
    };
    let result = process::run_prediction(
        &root,
        &hex(&token),
        target,
        n::cold_source_bytes(source),
        cancel,
        runtime_cancel,
    );
    if cancel.load(std::sync::atomic::Ordering::Acquire)
        || runtime_cancel.load(std::sync::atomic::Ordering::Acquire)
    {
        return Ok(PredictionOutcome::Deferred);
    }
    let Some(reply) = result? else {
        return Ok(PredictionOutcome::Deferred);
    };
    checked_artifact(compiler, source, spec, &reply, "artifact\t")?;
    Ok(PredictionOutcome::Compiled)
}
