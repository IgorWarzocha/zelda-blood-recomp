use super::*;

impl Draw {
    pub(crate) fn encode(
        &self,
        ctx: &crate::context::Context,
        cmd: vk::CommandBuffer,
        dynamic_vertex_input: bool,
        prior: Option<&Draw>,
    ) -> [u64; 5] {
        let fixed = self.encode_fixed(ctx, cmd, dynamic_vertex_input, prior);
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
            if !same_vertices || dynamic_vertex_input && fixed[2] == 0 {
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
            fixed[0],
            fixed[1],
            fixed[2],
            if same_vertices && (!dynamic_vertex_input || fixed[2] != 0) {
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
