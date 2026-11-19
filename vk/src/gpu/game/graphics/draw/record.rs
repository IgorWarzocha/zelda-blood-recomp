use super::*;

impl GameRenderer {
    /// Metadata only: the exact attachments about to enter dynamic rendering.
    fn capture_draw_target(&self, state: &mut String, id: u64) {
        use std::fmt::Write as _;
        let Some(view) = self.graphics.views.get(&id) else {
            return;
        };
        let _ = writeln!(
            state,
            "target view={id} handle={:?} image={} format={:?} aspect={:?} base_level={} levels={} base_layer={} layers={} depth_slice={} usage={:?}",
            view.handle,
            view.image,
            view.format,
            view.aspect,
            view.base_level,
            view.levels,
            view.base_layer,
            view.layers,
            view.depth_slice,
            view.usage
        );
        if let Some(image) = self.graphics.images.get(&view.image) {
            let _ = writeln!(
                state,
                "target_image id={} handle={:?} format={:?} extent={:?} view_extent={:?} samples={:?} generation={} levels={} layers={} usage={:?} rendering_layout=GENERAL",
                view.image,
                image.handle,
                image.format,
                image.extent,
                image.view_extent(view),
                image.samples,
                image.generation,
                image.levels,
                image.layers,
                image.usage
            );
            for layer in view.base_layer..view.base_layer + view.layers {
                let initialization_layer = if view.depth_slice { 0 } else { layer };
                for level in view.base_level..view.base_level + view.levels {
                    let _ = writeln!(
                        state,
                        "target_subresource image={} layer={layer} level={level} initialized_before_draw={:?}",
                        view.image,
                        image
                            .initialized
                            .get((initialization_layer * image.levels + level) as usize)
                    );
                }
            }
        }
    }

    pub(super) fn record_draw(
        &mut self,
        packet: &DrawPacket<'_>,
        colors: &[vk::RenderingAttachmentInfo<'_>],
        depth: Option<&vk::RenderingAttachmentInfo<'_>>,
        stencil: Option<&vk::RenderingAttachmentInfo<'_>>,
        set: vk::DescriptorSet,
        heap: Option<&super::super::heap::Bound>,
        mesh: Option<MeshDispatch>,
        shading_rate: Option<&super::super::shading_rate::Attachment>,
        feedback: &[u64],
        native: Option<&super::super::super::native::Invocation<'_>>,
        mut accesses: super::super::super::dependencies::Accesses<'_>,
    ) -> Result<(), Error> {
        let samples = self.graphics.pipelines[&packet.pipeline].samples;
        let scope = if feedback.is_empty() {
            super::super::super::rendering_scope::Scope::new(
                packet.area,
                colors,
                depth,
                stencil,
                shading_rate.map(|rate| (rate.view, rate.texel)),
                samples,
                packet
                    .colors
                    .iter()
                    .filter_map(|c| c.view)
                    .chain(packet.depth.iter().map(|d| d.view))
                    .map(|view| self.graphics.dependency_image(view))
                    .collect(),
            )
        } else {
            None
        };
        let loads = colors.iter().chain(depth).chain(stencil).all(|a| {
            a.image_view == vk::ImageView::null() || a.load_op == vk::AttachmentLoadOp::LOAD
        });
        self.prepare_rendering_scope(scope.as_ref(), loads);
        let command = self.draw_recording_command()?;
        self.counter_draw_boundary(command, mesh.is_some())?;
        let profile = self.profile_draw_prepare(
            command,
            packet,
            mesh,
            self.graphics.pipelines[&packet.pipeline].handle,
        )?;
        if let Some(native) = native {
            let native_accesses = self.native_accesses(
                native.roots,
                native.buffers,
                self.graphics.pipelines[&packet.pipeline].stages,
            )?;
            if accesses.entries.is_empty() {
                accesses.entries = native_accesses;
            } else {
                accesses.entries.extend(native_accesses);
            }
        }
        for vertex in packet.vertices {
            accesses.entries.push(self.buffer_range_access(
                vertex.buffer,
                vertex.offset,
                vertex.size,
                vk::PipelineStageFlags2::VERTEX_ATTRIBUTE_INPUT,
                false,
            ));
        }
        if let Some(index) = &packet.index {
            accesses.entries.push(self.buffer_range_access(
                index.buffer,
                index.offset,
                index.size,
                vk::PipelineStageFlags2::INDEX_INPUT,
                false,
            ));
        }
        if let Some(args) = packet.indirect {
            accesses.entries.push(self.buffer_range_access(
                args.buffer,
                args.offset,
                20,
                vk::PipelineStageFlags2::DRAW_INDIRECT,
                false,
            ));
        }
        match mesh {
            Some(MeshDispatch::Indirect {
                buffer,
                offset,
                count,
                stride,
            }) => {
                if count != 0 {
                    let size = u64::from(count - 1) * u64::from(stride) + 12;
                    accesses.entries.push(self.buffer_range_access(
                        buffer,
                        offset,
                        size,
                        vk::PipelineStageFlags2::DRAW_INDIRECT,
                        false,
                    ));
                }
            }
            Some(MeshDispatch::IndirectCount {
                buffer,
                offset,
                count_buffer,
                count_offset,
                max_count,
                stride,
            }) => {
                if max_count != 0 {
                    let size = u64::from(max_count - 1) * u64::from(stride) + 12;
                    accesses.entries.push(self.buffer_range_access(
                        buffer,
                        offset,
                        size,
                        vk::PipelineStageFlags2::DRAW_INDIRECT,
                        false,
                    ));
                }
                accesses.entries.push(self.buffer_range_access(
                    count_buffer,
                    count_offset,
                    4,
                    vk::PipelineStageFlags2::DRAW_INDIRECT,
                    false,
                ));
            }
            _ => {}
        }
        for target in packet.colors.iter().filter_map(|c| c.view) {
            accesses.entries.push(self.image_access(
                target,
                vk::PipelineStageFlags2::COLOR_ATTACHMENT_OUTPUT,
                true,
            ));
        }
        if let Some(target) = &packet.depth {
            accesses.entries.push(self.image_access(
                target.view,
                vk::PipelineStageFlags2::EARLY_FRAGMENT_TESTS
                    | vk::PipelineStageFlags2::LATE_FRAGMENT_TESTS,
                true,
            ));
        }
        self.order_prepared_accesses(command, accesses);
        let pipeline = self
            .graphics
            .pipelines
            .get(&packet.pipeline)
            .ok_or(Error::Missing)?;
        if pipeline.heap.is_some() != heap.is_some() {
            return Err(Error::Phase);
        }
        let current = native.and_then(|native| native.state);
        let current_raster = current.map_or(pipeline.raster, |state| state.raster);
        let current_depth = current.map_or(pipeline.depth_state, |state| state.depth);
        let current_negative_one = current.map_or(pipeline.negative_one_to_one, |state| {
            state.negative_one_to_one
        });
        let current_mask = current.map_or(pipeline.sample_mask, |state| state.sample_mask);
        let current_coverage =
            current.map_or(pipeline.alpha_to_coverage, |state| state.alpha_to_coverage);
        if let Some(capture) = self
            .logical
            .pipeline_capture
            .as_ref()
            .filter(|c| c.first(packet.pipeline, "draw"))
        {
            use std::fmt::Write as _;
            let mut state = format!(
                "current_native_fixed_state={current:?}\nviewport={:?}\nscissor={:?}\narea={:?}\nraster={:?}\nnegative_one_to_one={}\ndepth={:?}\nsample_mask={:#x} alpha_to_coverage={}\nshading_rate={:?}\nlinked_pre={} linked_fs={}\n",
                packet.viewport,
                packet.scissor,
                packet.area,
                current_raster,
                current_negative_one,
                current_depth,
                current_mask,
                current_coverage,
                pipeline.shading_rate,
                pipeline.pre_raster.is_some(),
                pipeline.fragment.is_some()
            );
            let _ = writeln!(
                state,
                "observation=recording_not_completion pipeline={} stages={:?} samples={:?} count={} instances={} first={} vertex_offset={} first_instance={} indexed={} indirect={} mesh={}",
                packet.pipeline,
                pipeline.stages,
                pipeline.samples,
                packet.count,
                packet.instances,
                packet.first,
                packet.vertex_offset,
                packet.first_instance,
                packet.index.is_some(),
                packet.indirect.is_some(),
                mesh.is_some()
            );
            let _ = writeln!(
                state,
                "vertex_bindings={:?}\nvertex_attributes={:?}",
                pipeline.vertex_bindings, pipeline.attributes
            );
            for (slot, target) in packet.colors.iter().enumerate() {
                let _ = writeln!(
                    state,
                    "color[{slot}] view={:?} clear={:?} rendering={:?}",
                    target.view,
                    target.clear,
                    colors.get(slot)
                );
                if let Some(view) = target.view {
                    self.capture_draw_target(&mut state, view);
                }
            }
            if let Some(target) = packet.depth.as_ref() {
                let _ = writeln!(
                    state,
                    "depth view={} clear={:?} rendering={depth:?} stencil={stencil:?}",
                    target.view, target.clear
                );
                self.capture_draw_target(&mut state, target.view);
            }
            if let Some(native) = native {
                let _ = writeln!(
                    state,
                    "native_roots={:x?}\nnative_buffers={:?}\nnative_output={:?}",
                    native.roots,
                    native.buffers,
                    native.state.and_then(|state| state.output.as_ref())
                );
            }
            capture.write(
                &format!("pipeline-{}-draw-state.txt", packet.pipeline),
                state.as_bytes(),
            )?;
        }
        let raster = (pipeline.pre_raster.is_some() || pipeline.dynamic_native)
            .then(|| (current_raster, current_negative_one, pipeline.shading_rate));
        let fragment = (pipeline.fragment.is_some() || pipeline.dynamic_native)
            .then(|| (current_depth, current_mask, current_coverage));
        if raster.is_some() && self.logical.native_graphics.is_none() {
            return Err(Error::Phase);
        }
        let (pipeline, layout) = (pipeline.handle, pipeline.layout);
        let stages = self.graphics.pipelines[&packet.pipeline].stages;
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
        {
            let driver_state = &mut self
                .submissions
                .recording
                .as_mut()
                .ok_or(Error::Phase)?
                .draw_state;
            driver_state.bind_pipeline(&device, command, pipeline);
            if let Some(heap) = heap {
                driver_state.bind_heap(
                    self.logical.native_graphics.as_ref().ok_or(Error::Phase)?,
                    command,
                    heap,
                );
            }
        }
        if let Some(native) = native {
            self.push_native_roots(command, layout, stages, native.roots, heap.is_some())?;
        }
        let retained = scope.is_some();
        let rendering_query = self.counter_prepare_draw(command, mesh.is_some(), retained)?;
        self.transition_feedback(command, feedback, true);
        self.begin_rendering_scope(command, &rendering, scope);
        unsafe {
            let driver_state = &mut self
                .submissions
                .recording
                .as_mut()
                .ok_or(Error::Phase)?
                .draw_state;
            if let Some((raster, negative_one, rate)) = &raster {
                driver_state.raster(
                    self.logical.native_graphics.as_ref().ok_or(Error::Phase)?,
                    &device,
                    command,
                    raster,
                    *negative_one,
                    rate,
                );
            }
            if let Some((depth, mask, coverage)) = &fragment {
                driver_state.fragment(
                    self.logical.native_graphics.as_ref().ok_or(Error::Phase)?,
                    &device,
                    command,
                    depth,
                    *mask,
                    *coverage,
                    samples,
                );
            }
            if let Some(state) = current {
                driver_state.blend(&device, command, state.blend_constants);
                if let Some(output) = &state.output {
                    driver_state.output(
                        self.logical.native_graphics.as_ref().ok_or(Error::Phase)?,
                        command,
                        output,
                    );
                }
            }
            if set != vk::DescriptorSet::null() {
                device.cmd_bind_descriptor_sets(
                    command,
                    vk::PipelineBindPoint::GRAPHICS,
                    layout,
                    0,
                    &[set],
                    &[],
                );
            }
            driver_state.viewport(&device, command, packet.viewport);
            driver_state.scissor(&device, command, packet.scissor);
            for vertex in packet.vertices {
                let buffer = self.buffers[&vertex.buffer].buffer;
                driver_state.bind_vertex(&device, command, vertex.binding, buffer, vertex.offset);
            }
        }
        if let Some(query) = rendering_query {
            self.counter_begin_rendering(query);
        }
        unsafe {
            self.profile_start(command, &profile);
            if let Some(mesh) = mesh {
                self.record_mesh(command, mesh)?;
            } else if let Some(index) = &packet.index {
                let buffer = self.buffers[&index.buffer].buffer;
                self.submissions
                    .recording
                    .as_mut()
                    .ok_or(Error::Phase)?
                    .draw_state
                    .bind_index(&device, command, buffer, index.offset, index.kind);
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
            if !retained {
                device.cmd_end_rendering(command);
            }
        }
        self.transition_feedback(command, feedback, false);
        self.finish_graphics()
    }
}
