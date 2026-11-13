//! Compile retained typed requests with the same device facts and live key ABI.
use super::*;

pub(super) fn compile(
    root: &Path,
    recipe: &native_shader::recipes::Recipe,
    caps: vk::NativeCapabilities,
    fault_source: Option<[u8; 32]>,
    compiler: &mut n::Compiler,
) -> Result<ComputeVariant, String> {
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
    spec.subgroup_size = if caps
        .subgroup32_stages
        .contains(vk::graphics::api::ShaderStageFlags::COMPUTE)
    {
        32
    } else {
        caps.subgroup_size
    };
    spec.cooperative_matrix = caps.cooperative_matrix;
    spec.dynamic_texture_offsets = caps.dynamic_texture_offsets;
    spec.fault_capture = fault_source == Some(recipe.identity);
    let artifact = compiler.compile(&source, &spec).map_err(|error| {
        format!(
            "known native compute compile source={:02x?}: {error}",
            recipe.identity
        )
    })?;
    let declarations =
        native_shader::images::declarations(n::Stage::Compute, &spec.images, &spec.samplers);
    Ok(ComputeVariant {
        source: source.identity(),
        artifact,
        declarations,
    })
}
