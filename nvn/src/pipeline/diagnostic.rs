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

    pub fn execution_selected(fingerprint: &[u8; 32]) -> bool {
        execution_stages().contains(fingerprint)
    }
}

/// Exact adapter-qualified fingerprints, not source hashes or trace IDs.
fn execution_stages() -> &'static [[u8; 32]] {
    static STAGES: OnceLock<Vec<[u8; 32]>> = OnceLock::new();
    STAGES.get_or_init(|| {
        let Some(raw) = std::env::var_os("ZELDA_RGP_EXECUTION_STAGES") else {
            return Vec::new();
        };
        let parsed = raw.to_str().and_then(|s| {
            s.split(',')
                .take(33)
                .map(|hex| {
                    if hex.len() != 64 || !hex.is_ascii() {
                        return None;
                    }
                    let mut hash = [0; 32];
                    for (i, byte) in hash.iter_mut().enumerate() {
                        *byte = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).ok()?;
                    }
                    Some(hash)
                })
                .collect::<Option<Vec<_>>>()
                .filter(|keys| (1..=32).contains(&keys.len()))
        });
        parsed.unwrap_or_else(|| {
            eprintln!(
                "nvn.rgp_execution disabled=invalid_stage_filter expected=1..32_hex_fingerprints"
            );
            Vec::new()
        })
    })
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

    pub(crate) fn primary_graphics_fingerprint(&self) -> Option<[u8; 8]> {
        if let Some(fp) = self.0.graphics_fingerprint {
            return Some(fp);
        }
        let ids = self.0.shader_identities.get()?;
        let fp = ids
            .stages
            .iter()
            .find(|(s, _)| *s == vk::ShaderStageFlags::FRAGMENT)
            .or_else(|| {
                ids.stages
                    .iter()
                    .find(|(s, _)| *s == vk::ShaderStageFlags::MESH_EXT)
            })
            .or_else(|| {
                ids.stages
                    .iter()
                    .find(|(s, _)| *s == vk::ShaderStageFlags::VERTEX)
            })
            .or_else(|| ids.stages.first())?
            .1;
        Some(fp[..8].try_into().unwrap())
    }

    pub(crate) fn append_shader_identities(&self, output: &mut String) {
        if let Some(fingerprint) = &self.0.compute_fingerprint {
            output.push_str(" stages=compute:");
            for byte in fingerprint {
                let _ = write!(output, "{byte:02x}");
            }
            return;
        }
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

    pub(crate) fn execution_stage(&self) -> Option<(usize, vk::ShaderStageFlags)> {
        let mut matches = self.execution_matches();
        let stage = matches.next()?;
        // One probe represents exactly one queried shader stage.
        matches.next().is_none().then_some(stage)
    }

    fn execution_matches(&self) -> impl Iterator<Item = (usize, vk::ShaderStageFlags)> + '_ {
        let keys = execution_stages();
        self.0
            .shader_identities
            .get()
            .into_iter()
            .flat_map(|ids| ids.stages.iter().map(|(stage, fp)| (*stage, fp)))
            .chain(
                self.0
                    .compute_fingerprint
                    .iter()
                    .map(|fp| (vk::ShaderStageFlags::COMPUTE, fp)),
            )
            .filter_map(move |(stage, fp)| {
                keys.iter().position(|key| key == fp).map(|id| (id, stage))
            })
    }

    pub(super) fn trace_execution_create(
        &self,
        handle: vk::Pipeline,
        route: &str,
        cache_only: bool,
    ) {
        use ash::vk::Handle;
        if self.0.ctx.renderer.execution_labels().is_none() {
            return;
        }
        let mut matches = self.execution_matches();
        if matches.next().is_none() {
            return;
        }
        let mut ids = String::new();
        self.append_shader_identities(&mut ids);
        if matches.next().is_some() {
            eprintln!(
                "nvn.rgp_execution phase=declined reason=multiple_selected_stages pso={} pipeline=0x{:x}{ids}",
                self.identity(),
                handle.as_raw()
            );
            return;
        }
        eprintln!(
            "nvn.rgp_execution phase=create pso={} pipeline=0x{:x} route={route} cache_only={cache_only}{ids}",
            self.identity(),
            handle.as_raw()
        );
    }
}
