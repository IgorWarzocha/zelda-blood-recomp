//! Capture at the qualified scene point; later guest work may overwrite inputs.
use super::{context::Context, *};

impl GameRenderer {
    pub fn capture_scene(
        &mut self,
        depth: u64,
        frame: u64,
        camera: SceneCamera,
    ) -> Result<(), Error> {
        let mut scene = self.scene.take().ok_or(Error::Phase)?;
        let result = (|| {
            if scene.pending.is_some() {
                return Err(failure("a captured scene has no reconstruction consumer"));
            }
            let image = self.graphics.images.get(&depth).ok_or(Error::Missing)?;
            if image.format != vk::Format::D32_SFLOAT
                || image.samples != vk::SampleCountFlags::TYPE_1
                || image.levels != 1
                || image.layers != 1
                || image.kind != vk::ImageType::TYPE_2D
                || !image.usage.contains(vk::ImageUsageFlags::TRANSFER_SRC)
                || !image.initialized[0].contains(vk::ImageAspectFlags::DEPTH)
            {
                return Err(failure(
                    "scene requires initialized single-sample D32 depth",
                ));
            }
            let (width, height, source_depth) =
                (image.extent.width, image.extent.height, image.handle);
            if width < 32
                || height < 32
                || width > scene.settings.output_width
                || height > scene.settings.output_height
            {
                return Err(failure("scene extent exceeds its reconstruction output"));
            }
            let source = self.buffers.get(&camera.buffer).ok_or(Error::Missing)?;
            if camera.offset & 3 != 0
                || camera
                    .offset
                    .checked_add(336)
                    .is_none_or(|end| end > source.size)
            {
                return Err(failure(
                    "camera uniform must contain the exact 21 vec4 rows",
                ));
            }
            let source_camera = source.buffer;
            let same_extent = scene.context.as_ref().is_some_and(|context| {
                let context = context.lock().unwrap_or_else(|p| p.into_inner());
                (context.width, context.height) == (width, height)
            });
            if !same_extent {
                scene.context = Some(Context::new(self, &scene.settings, width, height)?);
            }
            let context = scene.context.as_ref().ok_or(Error::Phase)?.clone();
            let (slot, receipt) = {
                let state = context.lock().map_err(|_| Error::Phase)?;
                (state.next, state.slots[state.next].clone())
            };
            if let Some(receipt) = receipt {
                if receipt.submitted().is_err() {
                    self.flush_recorded("scene-slot-reuse")?;
                }
                // Only this slot's actual N-8 consumer owns CPU-ring/view reuse.
                self.wait_submitted(receipt.submitted()?.submitted())?;
            }
            self.note_buffer_ranges([(camera.buffer, camera.offset, 336)])?;
            let command = self.begin_graphics()?;
            self.finish_counter_segment("host-scene-capture")?;
            self.end_rendering_scope();
            let retained = context.clone();
            self.defer_release(move |_| drop(retained));
            self.order_accesses(
                command,
                vec![
                    self.buffer_range_access(
                        camera.buffer,
                        camera.offset,
                        336,
                        vk::PipelineStageFlags2::COPY,
                        false,
                    ),
                    self.texture_access(depth, vk::PipelineStageFlags2::COPY, false),
                ],
            );
            let mut state = context.lock().map_err(|_| Error::Phase)?;
            let reset = state
                .previous
                .is_none_or(|(_, previous)| previous.checked_add(1) != Some(frame));
            let previous = state.previous.map(|(slot, _)| slot);
            let push = ash::khr::push_descriptor::Device::new(
                self.loaded.instance(),
                &self.logical.device,
            );
            state.camera.record(
                command,
                slot,
                previous,
                source_camera,
                camera.offset,
                width,
                height,
                reset,
                &push,
            );
            state.motion.capture_depth(command, slot, source_depth)?;
            drop(state);
            self.record_operation()?;
            scene.pending = Some(Pending {
                context,
                frame,
                slot,
                reset,
            });
            Ok(())
        })();
        self.scene = Some(scene);
        result
    }
}
