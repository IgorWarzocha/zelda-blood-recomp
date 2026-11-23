//! Original artifact/recipe names for opt-in GPU or driver diagnostics.
use super::*;

impl Key {
    pub(super) fn diagnostic(&self, recipe: Option<[u8; 32]>) -> Option<nvn::GraphicsIdentity> {
        static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !*ENABLED.get_or_init(|| {
            std::env::var("ZELDA_GPU_OPERATION_PROFILE_CAUSAL").as_deref() == Ok("1")
                || std::env::var_os("ZELDA_NATIVE_PIPELINE_CAPTURE_RECIPES").is_some()
                || std::env::var_os("ZELDA_RGP_PIPELINE_MAP").is_some()
                || std::env::var("ZELDA_VERTEX_ISSUE").as_deref() == Ok("1")
        }) {
            return None;
        }
        let stages = [
            vk::ShaderStageFlags::VERTEX,
            vk::ShaderStageFlags::FRAGMENT,
            vk::ShaderStageFlags::TASK_EXT,
            vk::ShaderStageFlags::MESH_EXT,
        ];
        Some(nvn::GraphicsIdentity::new(
            stages
                .into_iter()
                .zip(self.stages)
                .filter_map(|(stage, fingerprint)| fingerprint.map(|id| (stage, id))),
            recipe,
        ))
    }

    pub(super) fn capture_shader_identities(&self, pipeline: &Pipeline) {
        if let Some(identity) = self.diagnostic(None) {
            pipeline.retain_graphics_identity(identity);
        }
    }
}
