use crate::{Draw, DrawArgs, Error, TextureView, graphics::GraphicsRecipe, pipeline::Installed};
use ash::vk;
use std::sync::Arc;
mod stores;
pub(crate) use stores::{AttachmentSlot, AttachmentStores};
pub(crate) struct Output {
    roles: Arc<Roles>,
    pub(crate) primitive_restart: bool,
    pub(crate) trace: Option<Box<Trace>>,
}

/// Immutable attachment writers, independent of shader and raster executable identity.
#[derive(PartialEq, Eq, Hash)]
pub(crate) struct Roles {
    colors: Box<[bool]>,
    depth: bool,
    stencil: bool,
}

impl Roles {
    pub(crate) fn bytes(&self) -> usize {
        std::mem::size_of::<Self>() + std::mem::size_of_val(self.colors.as_ref())
    }
}

pub(crate) struct Trace {
    pub colors: Box<[crate::graphics::ColorState]>,
    pub topology: vk::PrimitiveTopology,
    pub discard: bool,
    pub cull: vk::CullModeFlags,
    pub depth_test: bool,
    pub sample_mask: u32,
    pub logic_op: Option<vk::LogicOp>,
    pub blend_constants: [f32; 4],
}

impl Output {
    pub(crate) fn roles(&self) -> &Arc<Roles> {
        &self.roles
    }

    pub fn new(r: &GraphicsRecipe, _samples: vk::SampleCountFlags) -> Self {
        let active = !r.raster.discard && r.sample_mask != 0;
        let stencil = |s: vk::StencilOpState| {
            s.write_mask != 0
                && [s.fail_op, s.pass_op, s.depth_fail_op]
                    .iter()
                    .any(|&op| op != vk::StencilOp::KEEP)
        };
        Self {
            primitive_restart: r.primitive_restart,
            roles: Arc::new(Roles {
                colors: r
                    .colors
                    .iter()
                    .map(|c| active && !c.blend.color_write_mask.is_empty())
                    .collect(),
                depth: active && r.depth.test && r.depth.write,
                stencil: active
                    && r.depth.stencil
                    && (stencil(r.depth.front) || stencil(r.depth.back)),
            }),
            trace: crate::program::window_trace::enabled().then(|| {
                Box::new(Trace {
                    colors: r.colors.into(),
                    topology: r.topology,
                    discard: r.raster.discard,
                    cull: r.raster.cull,
                    depth_test: r.depth.test,
                    sample_mask: r.sample_mask,
                    logic_op: r.logic_op,
                    blend_constants: r.blend_constants,
                })
            }),
        }
    }
    pub(crate) fn runs(d: &Draw) -> bool {
        match d.args {
            DrawArgs::Direct {
                count, instances, ..
            }
            | DrawArgs::Indexed {
                count, instances, ..
            } => count != 0 && instances != 0,
            DrawArgs::Mesh { groups } => !groups.contains(&0),
            DrawArgs::Indirect { count, .. } => count != 0,
            DrawArgs::MeshIndirect { .. } => true,
        }
    }
    pub(crate) fn color_writes(&self, d: &Draw, slot: usize) -> bool {
        self.roles.colors.get(slot).copied().unwrap_or(false) && Self::runs(d)
    }
    pub fn attachments(
        &self,
        d: &Draw,
        mut f: impl FnMut(&TextureView, vk::ImageAspectFlags, bool),
    ) {
        self.attachment_slots(d, |slot, view, write| f(view, slot.aspect(), write));
    }
    pub(crate) fn attachment_slots(
        &self,
        d: &Draw,
        mut f: impl FnMut(AttachmentSlot, &TextureView, bool),
    ) {
        let runs = Self::runs(d);
        for (slot, (v, w)) in d.colors.iter().zip(&self.roles.colors).enumerate() {
            if let Some(v) = v {
                f(AttachmentSlot::Color(slot), v, *w && runs)
            }
        }
        if let Some(v) = &d.depth {
            f(AttachmentSlot::Depth, v, self.roles.depth && runs)
        }
        if let Some(v) = &d.stencil {
            f(AttachmentSlot::Stencil, v, self.roles.stencil && runs)
        }
    }
    pub fn check(&self, d: &Draw, p: &Installed) -> Result<(), Error> {
        use vk::ShaderStageFlags as S;
        if self.roles.colors.len() != d.colors.len() {
            return Err(Error::Invalid("attachment/pipeline slot count mismatch"));
        }
        if p.dynamic_vertex_input
            && let Some(input) = &d.vertex_input
        {
            input.check(&p.ctx, &d.args)?;
        }
        if matches!(
            d.args,
            DrawArgs::Mesh { .. } | DrawArgs::MeshIndirect { .. }
        ) != p.stages.contains(S::MESH_EXT)
        {
            return Err(Error::Invalid("mesh launch/pipeline mismatch"));
        }
        match &d.args {
            DrawArgs::Mesh { groups } => {
                let caps = &p.ctx.caps;
                let (dims, total) = if p.stages.contains(S::TASK_EXT) {
                    (caps.task_groups, caps.task_group_total)
                } else {
                    (caps.mesh_groups, caps.mesh_group_total)
                };
                if groups.iter().zip(dims).any(|(&n, max)| n > max)
                    || groups
                        .iter()
                        .try_fold(1u32, |n, &g| n.checked_mul(g))
                        .is_none_or(|n| n > total)
                {
                    return Err(Error::Invalid("mesh launch exceeds device limits"));
                }
            }
            DrawArgs::MeshIndirect { source } => {
                if source.size() < 12 || source.span.offset % 4 != 0 {
                    return Err(Error::Invalid("invalid mesh 3D indirect arguments"));
                }
            }
            _ => {}
        }
        Ok(())
    }
}
