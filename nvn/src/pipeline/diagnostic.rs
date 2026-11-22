//! Immutable stage identities supplied by the shader artifact owner.
use super::Pipeline;
use ash::vk;
use std::{fmt::Write, sync::OnceLock};

/// Original immutable artifact names, optionally joined to a persisted recipe.
/// This is diagnostic metadata only, never a shader or executable cache key.
pub struct GraphicsIdentity {
    stages: Box<[(vk::ShaderStageFlags, [u8; 32])]>,
    recipe: Option<[u8; 32]>,
}

impl GraphicsIdentity {
    pub fn new(
        stages: impl Iterator<Item = (vk::ShaderStageFlags, [u8; 32])>,
        recipe: Option<[u8; 32]>,
    ) -> Self {
        Self {
            stages: stages.collect(),
            recipe,
        }
    }
}

pub(super) struct Identities {
    stages: Box<[(vk::ShaderStageFlags, [u8; 32])]>,
    recipe: OnceLock<[u8; 32]>,
}

impl Pipeline {
    /// Install metadata before executable creation when selected native driver
    /// capture is requested. Ordinary operation profiling uses the same owner.
    pub fn retain_graphics_identity(&self, identity: GraphicsIdentity) {
        let ids = self.0.shader_identities.get_or_init(|| {
            Box::new(Identities {
                stages: identity.stages,
                recipe: OnceLock::new(),
            })
        });
        if let Some(recipe) = identity.recipe {
            let _ = ids.recipe.set(recipe);
        }
    }

    pub(super) fn graphics_capture(
        &self,
    ) -> Option<native_vk::graphics::DeviceGraphicsCapture<'_>> {
        let ids = self.0.shader_identities.get()?;
        self.0
            .ctx
            .renderer
            .graphics_capture(ids.recipe.get()?, &ids.stages)
    }

    /// The already verified recipe that installed these physical stages.
    /// Retain it only when profiling or driver capture metadata was enabled.
    pub fn retain_graphics_recipe(&self, recipe: [u8; 32]) {
        if let Some(identities) = self.0.shader_identities.get() {
            let _ = identities.recipe.set(recipe);
        }
    }

    pub(crate) fn append_shader_identities(&self, output: &mut String) {
        let Some(identities) = self.0.shader_identities.get() else {
            return;
        };
        output.push_str(" stages=");
        for (index, (stage, fingerprint)) in identities.stages.iter().enumerate() {
            if index != 0 {
                output.push(',');
            }
            let name = match *stage {
                vk::ShaderStageFlags::VERTEX => "vertex",
                vk::ShaderStageFlags::FRAGMENT => "fragment",
                vk::ShaderStageFlags::TASK_EXT => "task",
                vk::ShaderStageFlags::MESH_EXT => "mesh",
                _ => "other",
            };
            let _ = write!(output, "{name}:");
            for byte in fingerprint {
                let _ = write!(output, "{byte:02x}");
            }
        }
        if let Some(recipe) = identities.recipe.get() {
            output.push_str(" recipe=");
            for byte in recipe {
                let _ = write!(output, "{byte:02x}");
            }
        }
    }
}
