use super::*;

/// Per-command-buffer graphics pipeline and dynamic state cache.
///
/// Vulkan 1.3/1.4 and RADV preserve graphics pipeline, dynamic state, vertex
/// input, and vertex/index buffer bindings across `vkCmdEndRendering`,
/// `vkCmdPipelineBarrier2`, transfer commands, `LOAD_OP_CLEAR` /
/// `vkCmdClearAttachments`, `vkCmdClearColorImage`, and compute dispatches.
/// Reset on new primary CB segment, after `vkCmdExecuteCommands`, and after
/// internal/DGC graphics pipelines (`ColorMask`, `StencilMask`, `Scene`, DGC).
#[derive(Default)]
pub(crate) struct DynamicStateCache<'a> {
    pub(crate) graphics_pipeline: Option<&'a Arc<crate::pipeline::Installed>>,
    pub(crate) raster: Option<(RasterDeclaration, &'a RasterValues, usize)>,
    pub(crate) viewport: Option<[u32; 6]>,
    pub(crate) scissor: Option<vk::Rect2D>,
    pub(crate) vertex_input: Option<&'a Arc<VertexInput>>,
    pub(crate) vertices_dynamic_stride: bool,
    pub(crate) vertices: Option<&'a Arc<[(u32, PhysicalSlice)]>>,
    pub(crate) index: Option<&'a (PhysicalSlice, vk::IndexType)>,
}

impl DynamicStateCache<'_> {
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

impl Draw {
    pub(crate) fn encode<'a>(
        &'a self,
        ctx: &crate::context::Context,
        cmd: vk::CommandBuffer,
        dynamic_vertex_input: bool,
        mut state: Option<&mut DynamicStateCache<'a>>,
    ) -> [u64; 5] {
        let vp_bits = viewport_bits(&self.viewport);
        let same_viewport = state.as_deref().and_then(|s| s.viewport) == Some(vp_bits);
        let same_scissor = state.as_deref().and_then(|s| s.scissor) == Some(self.scissor);
        let same_input = dynamic_vertex_input
            && state
                .as_deref()
                .and_then(|s| s.vertex_input)
                .zip(self.vertex_input.as_ref())
                .is_some_and(|(a, b)| a.same_declaration(b));
        let same_vertices = !self.vertices.is_empty()
            && state.as_deref().is_some_and(|s| {
                (!dynamic_vertex_input || s.vertices_dynamic_stride)
                    && s.vertices.is_some_and(|prev| {
                        Arc::ptr_eq(prev, &self.vertices)
                            || prev.len() == self.vertices.len()
                                && prev
                                    .iter()
                                    .zip(self.vertices.iter())
                                    .all(|((a, prior), (b, next))| a == b && prior.same_range(next))
                    })
            });
        let same_index = state
            .as_deref()
            .and_then(|s| s.index)
            .zip(self.index.as_ref())
            .is_some_and(|((a, at), (b, bt))| at == bt && a.same_range(b));
        let device = &ctx.vk;
        unsafe {
            if !same_viewport {
                device.cmd_set_viewport(cmd, 0, &[self.viewport]);
                if let Some(cache) = state.as_deref_mut() {
                    cache.viewport = Some(vp_bits);
                }
            }
            if !same_scissor {
                device.cmd_set_scissor(cmd, 0, &[self.scissor]);
                if let Some(cache) = state.as_deref_mut() {
                    cache.scissor = Some(self.scissor);
                }
            }
            if dynamic_vertex_input && !same_input {
                self.vertex_input.as_ref().unwrap().encode(ctx, cmd);
                if let Some(cache) = state.as_deref_mut() {
                    cache.vertex_input = self.vertex_input.as_ref();
                }
            }
            if !self.vertices.is_empty() && (!same_vertices || dynamic_vertex_input && !same_input)
            {
                for (i, s) in self.vertices.iter() {
                    if dynamic_vertex_input
                        && let Some(stride) = self.vertex_input.as_ref().unwrap().stride(*i)
                    {
                        device.cmd_bind_vertex_buffers2(
                            cmd,
                            *i,
                            &[s.span.buffer.handle],
                            &[s.span.offset],
                            None,
                            Some(&[u64::from(stride)]),
                        );
                    } else {
                        device.cmd_bind_vertex_buffers(
                            cmd,
                            *i,
                            &[s.span.buffer.handle],
                            &[s.span.offset],
                        );
                    }
                }
                if let Some(cache) = state.as_deref_mut() {
                    cache.vertices = Some(&self.vertices);
                    cache.vertices_dynamic_stride = dynamic_vertex_input;
                }
            }
            if !same_index && let Some(idx @ (s, ty)) = &self.index {
                device.cmd_bind_index_buffer(cmd, s.span.buffer.handle, s.span.offset, *ty);
                if let Some(cache) = state.as_deref_mut() {
                    cache.index = Some(idx);
                }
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
                DrawArgs::Direct(args) => device.cmd_draw(
                    cmd,
                    args.vertex_count,
                    args.instance_count,
                    args.first_vertex,
                    args.first_instance,
                ),
                DrawArgs::Indexed(args) => device.cmd_draw_indexed(
                    cmd,
                    args.index_count,
                    args.instance_count,
                    args.first_index,
                    args.vertex_offset,
                    args.first_instance,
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
            if same_vertices && (!dynamic_vertex_input || same_input) {
                self.vertices.len() as u64
            } else {
                0
            },
            u64::from(same_index),
        ]
    }
    pub(crate) fn encode_fixed(
        &self,
        ctx: &crate::context::Context,
        cmd: vk::CommandBuffer,
        dynamic_vertex_input: bool,
        prior: Option<&Draw>,
    ) -> [u64; 3] {
        let same_viewport =
            prior.is_some_and(|p| viewport_bits(&p.viewport) == viewport_bits(&self.viewport));
        let same_scissor = prior.is_some_and(|p| p.scissor == self.scissor);
        let same_input = dynamic_vertex_input
            && prior.is_some_and(|p| {
                p.vertex_input
                    .as_ref()
                    .zip(self.vertex_input.as_ref())
                    .is_some_and(|(a, b)| a.same_declaration(b))
            });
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
        }
        [
            u64::from(same_viewport),
            u64::from(same_scissor),
            u64::from(same_input),
        ]
    }
}

fn viewport_bits(v: &vk::Viewport) -> [u32; 6] {
    [v.x, v.y, v.width, v.height, v.min_depth, v.max_depth].map(f32::to_bits)
}
