//! The native compiler publishes only optimized and validated products.
use super::{Artifact, CompileFailure, Source, Specialization, optimizer};

fn lower(source: &Source, specialization: &Specialization) -> Result<Artifact, CompileFailure> {
    Ok(source.decoded()?.compile(
        source
            .task
            .as_ref()
            .map(|task| (&*task.control, &*task.code)),
        specialization,
    )?)
}

pub(super) fn compile(
    source: &Source,
    specialization: &Specialization,
) -> Result<(Artifact, bool), CompileFailure> {
    let mut artifact = lower(source, specialization)?;
    let large = optimizer::policy::large_cfg(&artifact);
    optimizer::optimize(&mut artifact, large, specialization.dynamic_texture_offsets)?;
    Ok((artifact, large))
}

/// Only a supervised allocation failure explicitly calls this policy.
pub(super) fn compile_after_allocation_failure(
    source: &Source,
    specialization: &Specialization,
) -> Result<Artifact, CompileFailure> {
    optimizer::verify()?;
    let mut artifact = lower(source, specialization)?;
    optimizer::bounded::optimize(&mut artifact, specialization.dynamic_texture_offsets)?;
    Ok(artifact)
}
