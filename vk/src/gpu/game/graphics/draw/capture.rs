//! Optional first-draw state and attachment metadata for private diagnostics.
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

    pub(super) fn capture_draw_state(
        &self,
        packet: &DrawPacket<'_>,
        colors: &[vk::RenderingAttachmentInfo<'_>],
        depth: Option<&vk::RenderingAttachmentInfo<'_>>,
        stencil: Option<&vk::RenderingAttachmentInfo<'_>>,
        mesh: Option<MeshDispatch>,
        native: Option<&super::super::super::native::Invocation<'_>>,
        current_raster: super::super::RasterState,
        current_depth: super::super::DepthState,
        current_negative_one: bool,
        current_mask: u32,
        current_coverage: bool,
    ) -> Result<(), Error> {
        let pipeline = &self.graphics.pipelines[&packet.pipeline];
        let current = native.and_then(|native| native.state);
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
        Ok(())
    }
}
