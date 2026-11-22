use crate::{
    Error, PhysicalSlice, TextureView,
    output::{AttachmentSlot, AttachmentStores},
};
use ash::vk;
use std::sync::Arc;
mod vertex_input;
pub use vertex_input::VertexInput;
#[derive(Clone)]
pub enum DrawArgs {
    Mesh {
        groups: [u32; 3],
    },
    MeshIndirect {
        source: PhysicalSlice,
    },
    Direct {
        count: u32,
        instances: u32,
        first: u32,
        first_instance: u32,
    },
    Indexed {
        count: u32,
        instances: u32,
        first: u32,
        vertex_offset: i32,
        first_instance: u32,
    },
    Indirect {
        source: PhysicalSlice,
        indexed: bool,
        count: u32,
        stride: u32,
    },
}
#[derive(Clone)]
pub struct Draw {
    pub rate: Option<crate::RateBinding>,
    pub colors: Arc<[Option<TextureView>]>,
    pub depth: Option<TextureView>,
    pub stencil: Option<TextureView>,
    pub area: vk::Rect2D,
    pub viewport: vk::Viewport,
    pub scissor: vk::Rect2D,
    pub vertices: Arc<[(u32, PhysicalSlice)]>,
    /// Exact occupancy before executable capacity canonicalization. Kept
    /// unchanged through ordered sparse descriptor resolution.
    pub binding_layouts: Arc<[crate::BindingLayout]>,
    pub vertex_input: Option<Arc<VertexInput>>,
    pub index: Option<(PhysicalSlice, vk::IndexType)>,
    pub args: DrawArgs,
    /// Exact sources and operand owners for the optional window receipt only.
    pub diagnostics: Option<Arc<crate::scene::DrawDiagnostics>>,
}
impl Draw {
    pub(crate) fn inputs(&self) -> impl Iterator<Item = &PhysicalSlice> {
        self.vertices
            .iter()
            .map(|(_, s)| s)
            .chain(self.index.iter().map(|(s, _)| s))
            .chain(match &self.args {
                DrawArgs::Indirect { source, .. } | DrawArgs::MeshIndirect { source } => {
                    Some(source)
                }
                _ => None,
            })
    }
    pub(crate) fn targets(&self) -> impl Iterator<Item = &TextureView> {
        self.colors
            .iter()
            .flatten()
            .chain(self.depth.iter())
            .chain(self.stencil.iter())
    }
    pub(crate) fn check(&self) -> Result<(), Error> {
        let indexed = matches!(
            &self.args,
            DrawArgs::Indexed { .. } | DrawArgs::Indirect { indexed: true, .. }
        );
        if indexed && self.index.is_none() {
            return Err(Error::Invalid("indexed draw without index buffer"));
        }
        if let DrawArgs::Indirect {
            source,
            indexed,
            count,
            stride,
        } = &self.args
        {
            let size = if *indexed { 20 } else { 16 };
            if source.span.offset % 4 != 0
                || *count > 1 && (*stride < size || stride % 4 != 0)
                || *count != 0
                    && (u64::from(count - 1) * u64::from(*stride) + u64::from(size) > source.size())
            {
                return Err(Error::Invalid("indirect draw range"));
            }
        }
        Ok(())
    }
    pub(crate) fn begin(
        &self,
        ctx: &crate::context::Context,
        cmd: vk::CommandBuffer,
        stores: AttachmentStores,
    ) {
        let device = &ctx.vk;
        let attachment = |v: &TextureView, slot| {
            vk::RenderingAttachmentInfo::default()
                .image_view(v.0.handle)
                .image_layout(vk::ImageLayout::GENERAL)
                .load_op(vk::AttachmentLoadOp::LOAD)
                .store_op(stores.op(slot))
        };
        let colors = self
            .colors
            .iter()
            .enumerate()
            .map(|(slot, v)| {
                v.as_ref()
                    .map(|v| attachment(v, AttachmentSlot::Color(slot)))
                    .unwrap_or_default()
            })
            .collect::<Vec<_>>();
        let depth = self
            .depth
            .as_ref()
            .map(|v| attachment(v, AttachmentSlot::Depth));
        let stencil = self
            .stencil
            .as_ref()
            .map(|v| attachment(v, AttachmentSlot::Stencil));
        let mut info = vk::RenderingInfo::default()
            .layer_count(1)
            .render_area(self.area)
            .color_attachments(&colors);
        let mut rate = self.rate.as_ref().map(|r| r.attachment());
        if let Some(r) = &mut rate {
            info = info.push_next(r);
        }
        if let Some(v) = &depth {
            info = info.depth_attachment(v)
        }
        if let Some(v) = &stencil {
            info = info.stencil_attachment(v)
        }
        unsafe { device.cmd_begin_rendering(cmd, &info) };
    }

    pub(crate) fn encode(
        &self,
        ctx: &crate::context::Context,
        cmd: vk::CommandBuffer,
        dynamic_vertex_input: bool,
        prior: Option<&Draw>,
    ) -> [u64; 5] {
        let same_viewport =
            prior.is_some_and(|p| viewport_bits(&p.viewport) == viewport_bits(&self.viewport));
        let same_scissor = prior.is_some_and(|p| p.scissor == self.scissor);
        let same_input = dynamic_vertex_input
            && prior.is_some_and(|p| {
                p.vertex_input
                    .as_ref()
                    .zip(self.vertex_input.as_ref())
                    .is_some_and(|(a, b)| Arc::ptr_eq(a, b))
            });
        let same_vertices = prior.is_some_and(|p| {
            Arc::ptr_eq(&p.vertices, &self.vertices)
                || p.vertices.len() == self.vertices.len()
                    && p.vertices
                        .iter()
                        .zip(self.vertices.iter())
                        .all(|((a, prior), (b, next))| a == b && prior.same_range(next))
        });
        let same_index = prior
            .and_then(|p| p.index.as_ref())
            .zip(self.index.as_ref())
            .is_some_and(|((a, at), (b, bt))| at == bt && a.same_range(b));
        let device = &ctx.vk;
        unsafe {
            if !same_viewport {
                device.cmd_set_viewport(cmd, 0, &[self.viewport]);
            }
            if !same_scissor {
                device.cmd_set_scissor(cmd, 0, &[self.scissor]);
            }
            if dynamic_vertex_input && !same_input {
                self.vertex_input.as_ref().unwrap().encode(ctx, cmd);
            }
            if !same_vertices {
                for (i, s) in self.vertices.iter() {
                    device.cmd_bind_vertex_buffers(
                        cmd,
                        *i,
                        &[s.span.buffer.handle],
                        &[s.span.offset],
                    );
                }
            }
            if !same_index && let Some((s, ty)) = &self.index {
                device.cmd_bind_index_buffer(cmd, s.span.buffer.handle, s.span.offset, *ty)
            }
            match &self.args {
                DrawArgs::Mesh { groups: [x, y, z] } => ctx
                    .mesh
                    .as_ref()
                    .unwrap()
                    .cmd_draw_mesh_tasks(cmd, *x, *y, *z),
                DrawArgs::MeshIndirect { source } => {
                    ctx.mesh.as_ref().unwrap().cmd_draw_mesh_tasks_indirect(
                        cmd,
                        source.span.buffer.handle,
                        source.span.offset,
                        1,
                        12,
                    )
                }
                DrawArgs::Direct {
                    count,
                    instances,
                    first,
                    first_instance,
                } => device.cmd_draw(cmd, *count, *instances, *first, *first_instance),
                DrawArgs::Indexed {
                    count,
                    instances,
                    first,
                    vertex_offset,
                    first_instance,
                } => device.cmd_draw_indexed(
                    cmd,
                    *count,
                    *instances,
                    *first,
                    *vertex_offset,
                    *first_instance,
                ),
                DrawArgs::Indirect {
                    source,
                    indexed,
                    count,
                    stride,
                } => {
                    if *indexed {
                        device.cmd_draw_indexed_indirect(
                            cmd,
                            source.span.buffer.handle,
                            source.span.offset,
                            *count,
                            *stride,
                        )
                    } else {
                        device.cmd_draw_indirect(
                            cmd,
                            source.span.buffer.handle,
                            source.span.offset,
                            *count,
                            *stride,
                        )
                    }
                }
            }
        }
        [
            u64::from(same_viewport),
            u64::from(same_scissor),
            u64::from(same_input),
            if same_vertices {
                self.vertices.len() as u64
            } else {
                0
            },
            u64::from(same_index),
        ]
    }
}

fn viewport_bits(v: &vk::Viewport) -> [u32; 6] {
    [v.x, v.y, v.width, v.height, v.min_depth, v.max_depth].map(f32::to_bits)
}
