//! Reconstruct into the real full-canvas HDR sidecar; never downsample it back.
use super::*;

impl GameRenderer {
    pub fn resolve_scene(
        &mut self,
        color: u64,
        frame: u64,
        output: SceneOutput,
    ) -> Result<RecordedScene, Error> {
        let mut scene = self.scene.take().ok_or(Error::Phase)?;
        let result = (|| {
            let pending = scene
                .pending
                .take()
                .ok_or_else(|| failure("scene reconstruction has no captured inputs"))?;
            if pending.frame != frame {
                return Err(failure("scene camera/depth belong to another frame"));
            }
            let mut state = pending.context.lock().map_err(|_| Error::Phase)?;
            let image = self.graphics.images.get(&color).ok_or(Error::Missing)?;
            if image.format != vk::Format::B10G11R11_UFLOAT_PACK32
                || image.extent.width != state.width
                || image.extent.height != state.height
                || image.samples != vk::SampleCountFlags::TYPE_1
                || image.levels != 1
                || image.layers != 1
                || !image.usage.contains(vk::ImageUsageFlags::SAMPLED)
                || !image.initialized[0].contains(vk::ImageAspectFlags::COLOR)
            {
                return Err(failure(
                    "reconstruction input is not the captured linear HDR scene",
                ));
            }
            let source_color = image.handle;
            let command = self.begin_graphics()?;
            let output_view = self.create_scene_output(output, &scene.settings)?;
            self.finish_counter_segment("host-scene-reconstruction")?;
            self.end_rendering_scope();
            let retained = pending.context.clone();
            self.defer_release(move |_| drop(retained));
            self.order_accesses(
                command,
                vec![
                    self.texture_access(color, vk::PipelineStageFlags2::COMPUTE_SHADER, false),
                    self.texture_access(
                        output.image,
                        vk::PipelineStageFlags2::COMPUTE_SHADER,
                        true,
                    ),
                ],
            );
            let camera_buffer = state.camera.buffer(pending.slot);
            let camera = motion::MotionCamera {
                buffer: camera_buffer,
                offset: state.camera.constants,
                stride: state.camera.stride,
            };
            state
                .motion
                .record(command, pending.slot, source_color, &camera, pending.reset)?;
            let frame = fsr::Frame {
                command,
                color: state.motion.color(),
                depth: state.motion.depth(pending.slot),
                motion: state.motion.motion(),
                output: output_view,
                render_width: state.width,
                render_height: state.height,
                // The GPU temporal producer supplies authoritative jitter/cut values.
                temporal: Some(fsr::GpuTemporal {
                    buffer: camera_buffer,
                    offset: state.camera.temporal,
                }),
                jitter: [0.0; 2],
                motion_scale: [1.0; 2],
                pre_exposure: 1.0,
                sharpness: scene.settings.sharpness,
                sharpen: scene.settings.sharpen,
                reset: pending.reset,
                auto_exposure: true,
                ultra_performance: false,
            };
            state.fsr.record(&frame).map_err(failure)?;
            barrier(&self.logical.device, command);
            self.scene_texture_written(output.image)?;
            self.record_operation()?;
            let status = self.record_scene_status(camera_buffer, state.camera.status)?;
            // The exact body receipt protects temporal UBO and camera slots.
            let sealed = self.seal_recorded()?.ok_or(Error::Phase)?;
            state.slots[pending.slot] = Some(sealed.clone());
            state.previous = Some((pending.slot, pending.frame));
            state.next = (pending.slot + 1) % 8;
            scene.resolved = scene.resolved.saturating_add(1);
            if scene.resolved.is_power_of_two() {
                eprintln!(
                    "vk FSR scene: reconstructed={} frame={} input={}x{} output={}x{} slot={}",
                    scene.resolved,
                    pending.frame,
                    state.width,
                    state.height,
                    scene.settings.output_width,
                    scene.settings.output_height,
                    pending.slot
                );
            }
            Ok(RecordedScene { status, sealed })
        })();
        self.scene = Some(scene);
        result
    }
}
