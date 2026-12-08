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
pub(crate) struct DynamicStateCache {
    pub(crate) graphics_pipeline: Option<Arc<crate::pipeline::Installed>>,
    pub(crate) raster: Option<(RasterDeclaration, RasterValues, usize)>,
    pub(crate) viewport: Option<[u32; 6]>,
    pub(crate) scissor: Option<vk::Rect2D>,
    pub(crate) vertex_input: Option<Arc<VertexInput>>,
    pub(crate) vertices_dynamic_stride: bool,
    pub(crate) vertex_slots: [(vk::Buffer, u64, u64); 16],
    pub(crate) index: Option<(vk::Buffer, u64, vk::IndexType)>,
}

impl DynamicStateCache {
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

impl Draw {
    pub(crate) fn encode(
        &self,
        ctx: &crate::context::Context,
        cmd: vk::CommandBuffer,
        dynamic_vertex_input: bool,
        mut state: Option<&mut DynamicStateCache>,
    ) -> [u64; 5] {
        let vp_bits = viewport_bits(&self.viewport);
        let same_viewport = state.as_deref().and_then(|s| s.viewport) == Some(vp_bits);
        let same_scissor = state.as_deref().and_then(|s| s.scissor) == Some(self.scissor);
        let same_input = dynamic_vertex_input
            && state
                .as_deref()
                .and_then(|s| s.vertex_input.as_ref())
                .zip(self.vertex_input.as_ref())
                .is_some_and(|(a, b)| a.same_declaration(b));
        let same_index = state
            .as_deref()
            .and_then(|s| s.index)
            .zip(self.index.as_ref())
            .is_some_and(|((ab, ao, at), (b, bt))| {
                at == *bt && ab == b.span.buffer.handle && ao == b.span.offset
            });
        let device = &ctx.vk;
        let mut any_vb_bound = false;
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
                    cache.vertex_input = self.vertex_input.clone();
                }
            }
            if !self.vertices.is_empty() {
                let mut handles = [vk::Buffer::null(); 16];
                let mut offsets = [0u64; 16];
                let mut strides = [0u64; 16];
                let mut run_len = 0usize;
                let mut run_first = 0u32;
                let mut run_dyn = false;
                let flush_run = |run_len: &mut usize,
                                 run_first: u32,
                                 run_dyn: bool,
                                 h: &[vk::Buffer; 16],
                                 o: &[u64; 16],
                                 s: &[u64; 16]| {
                    let n = *run_len;
                    if n == 0 {
                        return;
                    }
                    if run_dyn {
                        device.cmd_bind_vertex_buffers2(
                            cmd,
                            run_first,
                            &h[..n],
                            &o[..n],
                            None,
                            Some(&s[..n]),
                        );
                    } else {
                        device.cmd_bind_vertex_buffers(cmd, run_first, &h[..n], &o[..n]);
                    }
                    *run_len = 0;
                };
                let vi_ref = if dynamic_vertex_input {
                    self.vertex_input.as_ref()
                } else {
                    None
                };
                let dyn_force = state
                    .as_deref()
                    .is_none_or(|c| dynamic_vertex_input && !c.vertices_dynamic_stride);
                for (i, s) in self.vertices.iter() {
                    let slot = *i;
                    let stride_opt = vi_ref.and_then(|vi| vi.stride(slot)).map(u64::from);
                    let stride_key = stride_opt.unwrap_or(u64::MAX);
                    let is_dyn = stride_opt.is_some();
                    let buf_handle = s.span.buffer.handle;
                    let buf_off = s.span.offset;
                    let idx = slot as usize;
                    let unchanged = !dyn_force
                        && state
                            .as_deref()
                            .and_then(|c| c.vertex_slots.get(idx))
                            .is_some_and(|&(cb, co, cs)| {
                                cb == buf_handle && co == buf_off && cs == stride_key
                            });
                    if unchanged {
                        continue;
                    }
                    any_vb_bound = true;
                    if let Some(cache) = state.as_deref_mut()
                        && let Some(slot_entry) = cache.vertex_slots.get_mut(idx)
                    {
                        *slot_entry = (buf_handle, buf_off, stride_key);
                    }
                    if run_len > 0 && (slot != run_first + run_len as u32 || is_dyn != run_dyn || run_len == 16)
                    {
                        flush_run(&mut run_len, run_first, run_dyn, &handles, &offsets, &strides);
                    }
                    if run_len == 0 {
                        run_first = slot;
                        run_dyn = is_dyn;
                    }
                    handles[run_len] = buf_handle;
                    offsets[run_len] = buf_off;
                    strides[run_len] = stride_opt.unwrap_or(0);
                    run_len += 1;
                }
                flush_run(&mut run_len, run_first, run_dyn, &handles, &offsets, &strides);
                if any_vb_bound && let Some(cache) = state.as_deref_mut() {
                    cache.vertices_dynamic_stride = dynamic_vertex_input;
                }
            }
            if !same_index && let Some((s, ty)) = &self.index {
                device.cmd_bind_index_buffer(cmd, s.span.buffer.handle, s.span.offset, *ty);
                if let Some(cache) = state.as_deref_mut() {
                    cache.index = Some((s.span.buffer.handle, s.span.offset, *ty));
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
            if !any_vb_bound {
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
