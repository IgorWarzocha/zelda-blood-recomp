//! Regenerate actual-used typed requests through the current native compiler.
use super::*;

impl Executor {
    pub(super) fn compile_native_compute_recipes(
        &mut self,
        root: &Path,
    ) -> Result<Vec<ComputeVariant>, Error> {
        let recipes = self.native_compute_recipes.take_pending();
        let total = recipes.len();
        let caps = self.gpu.native_capabilities();
        let mut variants = Vec::with_capacity(total);
        for (index, mut recipe) in recipes.into_iter().enumerate() {
            let source = n::Source::load_native(root, &recipe.identity).map_err(|error| {
                Error::Unsupported(format!("known native compute source: {error}"))
            })?;
            if source
                .info()
                .map_err(|error| {
                    Error::Unsupported(format!("known native compute info: {error:?}"))
                })?
                .stage
                != n::Stage::Compute
            {
                return Err(Error::Argument.context("native compute recipe names another stage"));
            }
            recipe.spec.subgroup_size = if caps
                .subgroup32_stages
                .contains(vk::graphics::api::ShaderStageFlags::COMPUTE)
            {
                32
            } else {
                caps.subgroup_size
            };
            recipe.spec.cooperative_matrix = caps.cooperative_matrix;
            recipe.spec.fault_capture = self.native_fault_source == Some(recipe.identity);
            let artifact = self
                .native_compiler
                .compile(&source, &recipe.spec)
                .map_err(|error| {
                    Error::Unsupported(format!("known native compute compile: {error}"))
                        .context(format!("source={:02x?}", recipe.identity))
                })?;
            let declarations = native_shader::images::declarations(
                n::Stage::Compute,
                &recipe.spec.images,
                &recipe.spec.samplers,
            );
            variants.push(ComputeVariant {
                artifact,
                declarations,
            });
            self.preparation_progress("KNOWN AMPERE VARIANTS", index + 1, total)?;
        }
        eprintln!(
            "nvn: known native compute requests rebuilt={total}; current compiler and device ABI, same live artifact/declaration keys; no roots or guest bindings restored"
        );
        Ok(variants)
    }
}
