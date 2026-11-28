use crate::{Draw, DrawArgs, Error, TextureView, graphics::GraphicsRecipe, pipeline::Installed};
use ash::vk;
use std::sync::Arc;
mod stores {
    //! A qualified attachment store policy is fixed for the whole rendering instance.
    use ash::vk;

    #[derive(Clone, Copy)]
    pub(crate) enum AttachmentSlot {
        Color(usize),
        Depth,
        Stencil,
    }

    impl AttachmentSlot {
        pub(crate) fn aspect(self) -> vk::ImageAspectFlags {
            match self {
                Self::Color(_) => vk::ImageAspectFlags::COLOR,
                Self::Depth => vk::ImageAspectFlags::DEPTH,
                Self::Stencil => vk::ImageAspectFlags::STENCIL,
            }
        }

        pub(crate) fn represented(self) -> bool {
            !matches!(self, Self::Color(slot) if slot >= u64::BITS as usize)
        }
    }

    /// Default is STORE. NONE is installed only after all physical aliases of the
    /// admitted launch have been merged and no writer can touch the target image.
    #[derive(Clone, Copy, Default, PartialEq, Eq)]
    pub(crate) struct AttachmentStores {
        colors_none: u64,
        depth_none: bool,
        stencil_none: bool,
    }

    impl AttachmentStores {
        pub(crate) fn retain_readonly(&mut self, slot: AttachmentSlot) {
            match slot {
                AttachmentSlot::Color(slot) if slot < u64::BITS as usize => {
                    self.colors_none |= 1u64 << slot;
                }
                AttachmentSlot::Depth => self.depth_none = true,
                AttachmentSlot::Stencil => self.stencil_none = true,
                _ => {}
            }
        }

        pub(crate) fn op(self, slot: AttachmentSlot) -> vk::AttachmentStoreOp {
            let none = match slot {
                AttachmentSlot::Color(slot) => {
                    slot < u64::BITS as usize && self.colors_none & (1u64 << slot) != 0
                }
                AttachmentSlot::Depth => self.depth_none,
                AttachmentSlot::Stencil => self.stencil_none,
            };
            if none {
                vk::AttachmentStoreOp::NONE
            } else {
                vk::AttachmentStoreOp::STORE
            }
        }

        pub(crate) fn none_counts(self) -> [u64; 3] {
            [
                u64::from(self.colors_none.count_ones()),
                u64::from(self.depth_none),
                u64::from(self.stencil_none),
            ]
        }
    }
}
pub(crate) use stores::{AttachmentSlot, AttachmentStores};
pub(crate) struct Output {
    roles: Arc<Roles>,
    pub(crate) primitive_restart: bool,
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
        }
    }
    pub(crate) fn runs(d: &Draw) -> bool {
        match d.args {
            DrawArgs::Direct(args) => args.vertex_count != 0 && args.instance_count != 0,
            DrawArgs::Indexed(args) => args.index_count != 0 && args.instance_count != 0,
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
