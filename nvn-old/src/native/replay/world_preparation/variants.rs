//! Compile retained typed requests with the same device facts and live key ABI.
use super::*;

pub(super) fn compile(
    root: &Path,
    recipe: &native_shader::recipes::Recipe,
    target: CpuPreparationTarget,
    fault_source: Option<[u8; 32]>,
    compiler: &mut n::Compiler,
) -> Result<ComputeVariant, String> {
    let (source, spec) = inputs(root, recipe, target, fault_source)?;
    let artifact = compiler.compile(&source, &spec).map_err(|error| {
        format!(
            "known native compute compile source={:02x?}: {error}",
            recipe.identity
        )
    })?;
    Ok(product(&source, &spec, artifact))
}

pub(super) fn inputs(
    root: &Path,
    recipe: &native_shader::recipes::Recipe,
    target: CpuPreparationTarget,
    fault_source: Option<[u8; 32]>,
) -> Result<(n::Source, n::Specialization), String> {
    let source = n::Source::load_native(root, &recipe.identity)
        .map_err(|error| format!("known native compute source: {error}"))?;
    if source
        .info()
        .map_err(|error| format!("known native compute info: {error:?}"))?
        .stage
        != n::Stage::Compute
    {
        return Err("native compute recipe names another stage".into());
    }
    let mut spec = recipe.spec.clone();
    spec.subgroup_size = target.compute_subgroup_size;
    spec.cooperative_matrix = target.cooperative_matrix;
    spec.preserved_float16 = target.preserved_float16;
    spec.denorm_flush_32 = target.denorm_flush_32;
    spec.dynamic_texture_offsets = target.dynamic_texture_offsets;
    spec.fault_capture = fault_source == Some(recipe.identity);
    Ok((source, spec))
}

pub(super) fn product(
    source: &n::Source,
    spec: &n::Specialization,
    artifact: std::sync::Arc<n::Artifact>,
) -> ComputeVariant {
    let declarations =
        native_shader::images::declarations(n::Stage::Compute, &spec.images, &spec.samplers, false);
    ComputeVariant {
        source: source.identity(),
        artifact,
        declarations,
    }
}
