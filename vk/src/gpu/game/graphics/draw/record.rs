use super::*;

impl GameRenderer {
    pub(super) fn record_draw(
        &mut self,
        packet: &DrawPacket<'_>,
        colors: &[vk::RenderingAttachmentInfo<'_>],
        depth: Option<&vk::RenderingAttachmentInfo<'_>>,
        stencil: Option<&vk::RenderingAttachmentInfo<'_>>,
        set: vk::DescriptorSet,
        mesh: Option<MeshDispatch>,
        shading_rate: Option<&super::super::shading_rate::Attachment>,
        feedback: &[u64],
    ) -> Result<(), Error> {
        let command = self.begin_graphics()?;
        self.counter_prepare(command)?;
        let pipeline = self
            .graphics
            .pipelines
            .get(&packet.pipeline)
            .ok_or(Error::Missing)?;
        let (pipeline, layout) = (pipeline.handle, pipeline.layout);
        let device = self.logical.device.clone();
        // Zero attachments is a native dynamic-rendering pass, not a reason
        // to skip rasterization: shaders may write storage buffers/images.
        // With no attachment samples, the pipeline's TYPE_1 controls coverage.
        let mut rendering = vk::RenderingInfo::default()
            .render_area(packet.area)
            .layer_count(1)
            .color_attachments(colors);
        if let Some(depth) = depth {
            rendering = rendering.depth_attachment(depth);
        }
        if let Some(stencil) = stencil {
            rendering = rendering.stencil_attachment(stencil);
        }
        let mut rate_attachment = vk::RenderingFragmentShadingRateAttachmentInfoKHR::default();
        if let Some(rate) = shading_rate {
            rate_attachment = rate_attachment
                .image_view(rate.view)
                .image_layout(vk::ImageLayout::FRAGMENT_SHADING_RATE_ATTACHMENT_OPTIMAL_KHR)
                .shading_rate_attachment_texel_size(rate.texel);
            rendering = rendering.push_next(&mut rate_attachment);
        }
        super::super::command::memory_barrier(&device, command);
        let profile = self.profile_draw_prepare(command, packet, mesh, pipeline)?;
        self.transition_feedback(command, feedback, true);
        unsafe {
            device.cmd_begin_rendering(command, &rendering);
            self.counter_begin(command, true, mesh.is_some())?;
            device.cmd_bind_pipeline(command, vk::PipelineBindPoint::GRAPHICS, pipeline);
            device.cmd_bind_descriptor_sets(
                command,
                vk::PipelineBindPoint::GRAPHICS,
                layout,
                0,
                &[set],
                &[],
            );
            device.cmd_set_viewport(command, 0, &[packet.viewport]);
            device.cmd_set_scissor(command, 0, &[packet.scissor]);
            for vertex in packet.vertices {
                device.cmd_bind_vertex_buffers(
                    command,
                    vertex.binding,
                    &[self.buffers[&vertex.buffer].buffer],
                    &[vertex.offset],
                );
            }
            self.profile_start(command, &profile);
            if let Some(mesh) = mesh {
                self.record_mesh(command, mesh)?;
            } else if let Some(index) = &packet.index {
                device.cmd_bind_index_buffer(
                    command,
                    self.buffers[&index.buffer].buffer,
                    index.offset,
                    index.kind,
                );
                if let Some(args) = packet.indirect {
                    device.cmd_draw_indexed_indirect(
                        command,
                        self.buffers[&args.buffer].buffer,
                        args.offset,
                        1,
                        20,
                    );
                } else {
                    device.cmd_draw_indexed(
                        command,
                        packet.count,
                        packet.instances,
                        packet.first,
                        packet.vertex_offset,
                        packet.first_instance,
                    );
                }
            } else {
                device.cmd_draw(
                    command,
                    packet.count,
                    packet.instances,
                    packet.first,
                    packet.first_instance,
                );
            }
            self.profile_end(command, profile);
            self.counter_end(command, true, mesh.is_some())?;
            device.cmd_end_rendering(command);
        }
        super::super::command::memory_barrier(&device, command);
        self.transition_feedback(command, feedback, false);
        self.finish_graphics()?;
        self.retain_counter_segment()
    }
}
