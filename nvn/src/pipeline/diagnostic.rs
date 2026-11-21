//! Immutable stage identities supplied by the shader artifact owner.
use super::Pipeline;
use ash::vk;
use std::fmt::Write;

impl Pipeline {
    /// Optional diagnostic metadata. The host supplies this only when native
    /// GPU operation profiling is enabled, once per installed executable.
    pub fn retain_shader_identities(
        &self,
        stages: impl Iterator<Item = (vk::ShaderStageFlags, [u8; 32])>,
    ) {
        self.0.shader_identities.get_or_init(|| stages.collect());
    }

    pub(crate) fn append_shader_identities(&self, output: &mut String) {
        let Some(stages) = self.0.shader_identities.get() else {
            return;
        };
        output.push_str(" stages=");
        for (index, (stage, fingerprint)) in stages.iter().enumerate() {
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
    }
}
