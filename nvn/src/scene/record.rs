//! Qualified scene operations are emitted once for one live epoch. The core
//! retains them inline with ordinary native queue programs.
use super::{Frame, SceneFrame, diagnostic::ResolveCapture, scene_error};
use crate::{Error, Recorder, Surface, TextureRegion, allocation::Span, commands::Op};
use ash::vk;
use native_vk::scene::DepthCamera;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

#[derive(Clone, Copy)]
enum Phase {
    Capture,
    Resolve,
}

pub(crate) struct SceneOp {
    frame: Arc<Frame>,
    phase: Phase,
    diagnostic: Option<Arc<ResolveCapture>>,
    submitted: AtomicU64,
}

impl Recorder<'_> {
    pub fn capture_scene(&mut self, frame: &SceneFrame) -> Result<(), Error> {
        let capture = &frame.0;
        if !Arc::ptr_eq(self.ctx, &capture.owner.context) {
            return Err(Error::WrongDevice);
        }
        self.attach(&capture.origin.camera, true, false, false)?;
        self.ops
            .push(Op::Scene(Arc::new(SceneOp::new(capture, Phase::Capture))));
        Ok(())
    }

    /// Place immediately before the qualified full-canvas companion composite;
    /// all original in-place HDR effects precede this exact read.
    pub fn reconstruct_scene(&mut self, frame: &SceneFrame) -> Result<(), Error> {
        self.reconstruct_scene_observed(frame, None)
    }

    pub(super) fn reconstruct_scene_observed(
        &mut self,
        frame: &SceneFrame,
        diagnostic: Option<Arc<ResolveCapture>>,
    ) -> Result<(), Error> {
        if !Arc::ptr_eq(self.ctx, &frame.0.owner.context) {
            return Err(Error::WrongDevice);
        }
        let mut op = SceneOp::new(&frame.0, Phase::Resolve);
        op.diagnostic = diagnostic;
        self.ops.push(Op::Scene(Arc::new(op)));
        Ok(())
    }
}

impl SceneOp {
    /// The armed lineage consumes the actual accepted native capture, not the
    /// earlier SDK marker that prepared it.
    pub(crate) fn camera_origin(
        &self,
        epoch: u64,
    ) -> Option<(&crate::PhysicalSlice, usize, Option<usize>, bool)> {
        (matches!(self.phase, Phase::Capture) && self.frame.epoch == epoch).then_some((
            &self.frame.origin.camera,
            self.frame.slot,
            self.frame.previous,
            self.frame.reset,
        ))
    }

    fn new(frame: &Arc<Frame>, phase: Phase) -> Self {
        Self {
            frame: frame.clone(),
            phase,
            diagnostic: None,
            submitted: AtomicU64::new(0),
        }
    }

    pub(crate) fn spans(&self, mut add: impl FnMut(&Span)) {
        if matches!(self.phase, Phase::Capture) {
            add(&self.frame.origin.camera.span);
        }
    }

    /// Region is a qualified complete subresource. The full-canvas output is
    /// private; its footprint does not grant authority over guest pool bytes.
    pub(crate) fn images(&self, mut add: impl FnMut(&Surface, TextureRegion, bool)) {
        let note = |add: &mut dyn FnMut(&Surface, TextureRegion, bool),
                    surface: &Surface,
                    aspects,
                    write| {
            add(
                surface,
                TextureRegion {
                    level: 0,
                    layer: 0,
                    aspects,
                    offset: [0; 3],
                    extent: surface.0.info.extent,
                },
                write,
            )
        };
        let origin = &self.frame.origin;
        match self.phase {
            Phase::Capture => note(
                &mut add,
                origin.depth.surface(),
                vk::ImageAspectFlags::DEPTH,
                false,
            ),
            Phase::Resolve => {
                note(
                    &mut add,
                    origin.hdr.surface(),
                    vk::ImageAspectFlags::COLOR,
                    false,
                );
                note(
                    &mut add,
                    self.frame.output.sampled.surface(),
                    vk::ImageAspectFlags::COLOR,
                    true,
                );
            }
        }
    }

    /// Claim before enqueue, in actual driver command-buffer order. A duplicate
    /// (even two references in the same batch) cannot rerun temporal history.
    pub(crate) fn claim(&self) -> Result<(), Error> {
        self.submitted
            .compare_exchange(0, u64::MAX, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| Error::Invalid("a temporal scene operation cannot be resubmitted"))?;
        let mut state = self
            .frame
            .state
            .lock()
            .map_err(|_| Error::Invalid("FSR frame poisoned"))?;
        match self.phase {
            Phase::Capture => state.claimed_capture = true,
            Phase::Resolve if !state.claimed_capture => {
                return Err(Error::Invalid(
                    "scene resolve was enqueued before its origin",
                ));
            }
            Phase::Resolve => {}
        }
        Ok(())
    }

    /// Only after physical queue acceptance. Construction/recording is not an
    /// accepted original producer and does not grant a frame lease to present.
    pub(crate) fn accepted(&self, receipt: &crate::Submission) {
        let value = receipt.value();
        let claim = self.submitted.swap(value, Ordering::AcqRel);
        debug_assert_eq!(claim, u64::MAX);
        let mut state = self.frame.state.lock().unwrap_or_else(|e| e.into_inner());
        match self.phase {
            Phase::Capture => state.accepted_capture = Some(receipt.clone()),
            Phase::Resolve => {
                state.accepted_resolve = Some(value);
                if let Some(capture) = &self.diagnostic {
                    capture.submitted.store(value, Ordering::Release);
                }
            }
        }
    }

    pub(crate) fn record(&self, command: vk::CommandBuffer) -> Result<(), Error> {
        let frame = &self.frame;
        let mut history = frame
            .owner
            .history
            .lock()
            .map_err(|_| Error::Invalid("FSR history poisoned"))?;
        let mut state = frame
            .state
            .lock()
            .map_err(|_| Error::Invalid("FSR frame poisoned"))?;
        if history.poisoned
            || history.live != Some(frame.epoch)
            || match self.phase {
                Phase::Capture => state.captured,
                Phase::Resolve => !state.captured || state.resolved,
            }
        {
            return Err(Error::Invalid(
                "scene capture/resolve must follow its own live epoch once",
            ));
        }
        // The shared recorder mutates history/descriptor assignment. Any
        // failure is terminal for this history: there is no replay of partial
        // temporal work or reuse of possibly rewritten descriptors.
        history.poisoned = true;
        let vk = &frame.owner.context.vk;
        match self.phase {
            Phase::Capture => {
                let camera = &frame.origin.camera.span;
                let depth = frame.origin.depth.surface();
                let images = [sync_image(depth, vk::ImageAspectFlags::DEPTH)
                    .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                    .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
                    .dst_stage_mask(vk::PipelineStageFlags2::COPY)
                    .dst_access_mask(vk::AccessFlags2::TRANSFER_READ)];
                let buffers = [vk::BufferMemoryBarrier2::default()
                    .buffer(camera.buffer.handle)
                    .offset(camera.offset)
                    .size(camera.len)
                    .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                    .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                    .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
                    .dst_stage_mask(vk::PipelineStageFlags2::COPY)
                    .dst_access_mask(vk::AccessFlags2::TRANSFER_READ)];
                unsafe {
                    vk.cmd_pipeline_barrier2(
                        command,
                        &vk::DependencyInfo::default()
                            .buffer_memory_barriers(&buffers)
                            .image_memory_barriers(&images),
                    );
                    history
                        .gpu
                        .capture(
                            command,
                            frame.slot,
                            frame.previous,
                            DepthCamera {
                                depth: depth.0.handle,
                                camera: camera.buffer.handle,
                                camera_offset: camera.offset,
                            },
                            frame.reset,
                            Some(frame.owner.fault_bank.handle),
                        )
                        .map_err(scene_error)?;
                }
                // Existing origin submission also publishes the narrow SDK camera
                // packet. No extra command buffer, queue submit or idle wait.
                {
                    let stage = Span {
                        buffer: frame.camera_packet.clone(),
                        offset: 0,
                        len: native_vk::scene::SdkCamera::BYTES as u64,
                    };
                    unsafe {
                        history
                            .gpu
                            .copy_sdk_camera(command, frame.slot, stage.buffer.handle);
                    }
                    crate::readback::host_visibility(&frame.owner.context, command, &stage);
                }
                state.captured = true;
            }
            Phase::Resolve => {
                let hdr = frame.origin.hdr.surface();
                let output = frame.output.sampled.surface();
                let read = sync_image(hdr, vk::ImageAspectFlags::COLOR)
                    .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                    .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
                    .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
                    .dst_access_mask(vk::AccessFlags2::SHADER_SAMPLED_READ);
                let write = sync_image(output, vk::ImageAspectFlags::COLOR)
                    .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                    .src_access_mask(vk::AccessFlags2::MEMORY_READ | vk::AccessFlags2::MEMORY_WRITE)
                    .dst_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
                    .dst_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE);
                unsafe {
                    vk.cmd_pipeline_barrier2(
                        command,
                        &vk::DependencyInfo::default().image_memory_barriers(&[read, write]),
                    );
                    history
                        .gpu
                        .resolve_observed(
                            command,
                            frame.slot,
                            hdr.0.handle,
                            frame.output.sdk,
                            state
                                .camera
                                .ok_or(Error::Invalid("SDK camera not acquired"))?,
                            self.diagnostic.as_ref().and_then(|capture| {
                                capture.timing.as_ref().map(|timing| (vk, timing.pool))
                            }),
                        )
                        .map_err(scene_error)?;
                    if let Some(capture) = &self.diagnostic {
                        let stage = &capture.temporal;
                        // This fresh private destination is retained by the
                        // SceneOp and cannot alias a guest buffer.
                        history.gpu.copy_temporal_diagnostic(
                            vk,
                            command,
                            frame.slot,
                            stage.buffer.handle,
                            stage.len == native_vk::scene::ORIGIN_CAMERA_CAPTURE_BYTES,
                        );
                        crate::readback::host_visibility(&frame.owner.context, command, stage);
                        history.gpu.copy_motion_diagnostic(
                            vk,
                            command,
                            frame.slot,
                            capture.motion.buffer.handle,
                        );
                        crate::readback::host_visibility(
                            &frame.owner.context,
                            command,
                            &capture.motion,
                        );
                    }
                    vk.cmd_pipeline_barrier2(
                        command,
                        &vk::DependencyInfo::default().image_memory_barriers(&[sync_image(
                            output,
                            vk::ImageAspectFlags::COLOR,
                        )
                        .src_stage_mask(vk::PipelineStageFlags2::COMPUTE_SHADER)
                        .src_access_mask(vk::AccessFlags2::SHADER_STORAGE_WRITE)
                        .dst_stage_mask(vk::PipelineStageFlags2::FRAGMENT_SHADER)
                        .dst_access_mask(vk::AccessFlags2::SHADER_SAMPLED_READ)]),
                    );
                }
                state.resolved = true;
            }
        }
        history.poisoned = false;
        Ok(())
    }
}

fn sync_image(image: &Surface, aspect: vk::ImageAspectFlags) -> vk::ImageMemoryBarrier2<'static> {
    vk::ImageMemoryBarrier2::default()
        .image(image.0.handle)
        .subresource_range(
            vk::ImageSubresourceRange::default()
                .aspect_mask(aspect)
                .level_count(1)
                .layer_count(1),
        )
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .old_layout(vk::ImageLayout::GENERAL)
        .new_layout(vk::ImageLayout::GENERAL)
}
