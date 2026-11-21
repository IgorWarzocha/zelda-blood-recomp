//! Immutable stage identities supplied by the shader artifact owner.
use super::Pipeline;
use ash::vk;
use std::{fmt::Write, sync::OnceLock};

pub(super) struct Identities {
    stages: Box<[(vk::ShaderStageFlags, [u8; 32])]>,
    recipe: OnceLock<[u8; 32]>,
}

impl Pipeline {
    /// Optional diagnostic metadata. The host supplies this only when native
    /// GPU operation profiling is enabled, once per installed executable.
    pub fn retain_shader_identities(
        &self,
        stages: impl Iterator<Item = (vk::ShaderStageFlags, [u8; 32])>,
    ) {
        self.0.shader_identities.get_or_init(|| {
            Box::new(Identities {
                stages: stages.collect(),
                recipe: OnceLock::new(),
            })
        });
    }

    /// The already verified recipe that installed these physical stages.
    /// Retain it only when profiling metadata was enabled for this pipeline.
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
