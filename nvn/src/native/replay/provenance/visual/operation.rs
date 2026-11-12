//! Explicit operation evidence, independent of unchanged present ancestry.
use super::*;
use crate::native::frame_dump::CaptureProducer;
use vk::graphics::{RecordedTextureReadback, TextureReadback, api as v};

pub(super) struct Operation {
    producer: CaptureProducer,
    before: RecordedTextureReadback,
    target: TextureReadback,
    target_bytes: u64,
    sources: Vec<[u8; 32]>,
}

impl Executor {
    pub(super) fn prepare_operation_capture(
        &mut self,
        runtime: &Runtime,
        stages: &[super::super::super::native_shader::Prepared],
        packet: &vk::graphics::DrawPacket<'_>,
        outputs: &[crate::record::AttachedTexture],
    ) -> Result<Option<Operation>, Error> {
        if !runtime
            .frame_dump
            .as_ref()
            .is_some_and(|dump| dump.operation_pending())
        {
            return Ok(None);
        }
        let output = outputs.first().ok_or(Error::Argument)?;
        let serial = output.serial.value();
        let image = self.textures.get(&serial).ok_or(Error::Object(serial))?.id;
        let desc = &runtime
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?
            .desc;
        // This selected boundary is one native single-sample color plane.
        // Reject other layouts rather than labelling a resolve as prior contents.
        if desc.target != 1 || desc.samples > 1 || desc.depth != 1 || desc.levels != 1 {
            return Err(Error::FrameDump(
                "operation target needs one native single-sample mip".into(),
            ));
        }
        let format = crate::native::texture_layout::format_info(desc.format)
            .map_err(|error| Error::FrameDump(format!("operation target format: {error:?}")))?;
        if format.expand_rgb
            || format.depth
            || format.stencil
            || format.conversion != crate::native::texture_layout::Conversion::None
        {
            return Err(Error::FrameDump(
                "operation target needs unconverted native color storage".into(),
            ));
        }
        let target_bytes = u64::from(desc.width.div_ceil(format.block.width))
            .checked_mul(u64::from(desc.height.div_ceil(format.block.height)))
            .and_then(|n| n.checked_mul(u64::from(format.block.bytes)))
            .ok_or(Error::Argument)?;
        let snapshot =
            self.native_pipeline_snapshot(runtime, packet.pipeline, stages, packet.images, outputs);
        let mut producer = CaptureProducer::from_operation(
            &snapshot,
            target_bytes.checked_mul(2).ok_or(Error::Argument)?,
        )?;
        let mut metadata = format!(
            "operation_target serial={serial} image={image} description={desc:#x?} attachment={output:#x?} pre_generation={} layout=tightly_packed_native_storage_blocks block={:?} target_bytes={target_bytes}\n",
            self.capture_image_generation(image)?,
            format.block
        );
        for binding in packet.images {
            if let Some(sampler) = binding.sampler {
                let _ = writeln!(
                    metadata,
                    "bound_sampler binding={} element={} gpu_sampler={sampler} guest_parameters={:x?}",
                    binding.binding,
                    binding.element,
                    self.images.capture_sampler_parameters(sampler)
                );
            }
        }
        producer.complete_operation(&metadata, Vec::new());
        let mut requests = producer.operation_input_requests(self)?;
        let target = TextureReadback {
            image,
            level: 0,
            layer: 0,
            aspect: v::ImageAspectFlags::COLOR,
        };
        requests.push(target);
        let before = self
            .gpu
            .record_texture_readbacks(&requests)
            .map_err(Error::Renderer)?;
        Ok(Some(Operation {
            producer,
            before,
            target,
            target_bytes,
            sources: stages.iter().map(|stage| stage.identity).collect(),
        }))
    }

    /// Called only after this draw's storage verdicts and write ownership exist.
    pub(in crate::native::replay) fn finish_visual_operation_capture(
        &mut self,
        runtime: &Runtime,
    ) -> Result<(), Error> {
        if !self
            .visual_capture
            .as_ref()
            .is_some_and(|capture| capture.operation.is_some())
        {
            return Ok(());
        }
        let mut capture = self.visual_capture.take().ok_or(Error::Argument)?;
        let mut operation = capture.operation.take().ok_or(Error::Argument)?;
        let image = operation.target.image;
        let generation = self.capture_image_generation(image)?;
        if capture.operation_recorded.is_none() || !capture.outputs.contains(&(image, generation)) {
            return Err(Error::FrameDump(
                "operation output generation changed before its private copy".into(),
            ));
        }
        let after = self
            .gpu
            .record_texture_readbacks(&[operation.target])
            .map_err(Error::Renderer)?;
        // Copy the same draw's private BDA output before sealing its prefix.
        // This immutable ticket shares the operation's physical/fault proof.
        let invocations = capture
            .invocations
            .as_ref()
            .map(|capture| {
                self.gpu
                    .record_buffer_readbacks(&[capture.readback()])
                    .map_err(Error::Renderer)
            })
            .transpose()?;
        self.finish_replay_recording()?;
        let batch = self.gpu.submitted_batch().ok_or(Error::Argument)?;
        let before = batch
            .bind_readback(operation.before)
            .map_err(Error::Renderer)?;
        let after = batch.bind_readback(after).map_err(Error::Renderer)?;
        let invocations = invocations
            .map(|recorded| {
                batch
                    .bind_buffer_readback(recorded)
                    .map_err(Error::Renderer)
            })
            .transpose()?;
        let completed = self
            .gpu
            .wait_submitted(after.submitted())
            .map_err(Error::Renderer)?;
        self.validate_storage_faults(runtime, &completed)?;
        if self.capture_image_generation(image)? != generation {
            return Err(Error::FrameDump(
                "operation output generation changed during completion".into(),
            ));
        }
        let mut inputs = before.read(&completed).map_err(Error::Renderer)?;
        let target_before = inputs.pop().ok_or(Error::Argument)?;
        let mut after_images = after.read(&completed).map_err(Error::Renderer)?;
        let target_after = after_images.pop().ok_or(Error::Argument)?;
        if target_before.len() as u64 != operation.target_bytes
            || target_after.len() as u64 != operation.target_bytes
        {
            return Err(Error::FrameDump(
                "operation target private ticket size changed".into(),
            ));
        }
        operation.producer.set_operation_inputs(inputs)?;
        let bytes = self
            .gpu
            .download_range(capture.buffer, 0, capture.bytes)
            .map_err(Error::Renderer)?;
        let mut physical = Vec::new();
        for (label, offset, size) in capture.ranges {
            let start = usize::try_from(offset).map_err(|_| Error::Argument)?;
            let end = usize::try_from(offset + size).map_err(|_| Error::Argument)?;
            physical.push((
                label,
                bytes.get(start..end).ok_or(Error::Argument)?.to_vec(),
            ));
        }
        physical.push(("target-before-native".into(), target_before));
        physical.push(("target-after-native".into(), target_after));
        if let Some(ticket) = invocations {
            let bytes = ticket
                .with_ranges(&completed, |ranges| ranges[0].to_vec())
                .map_err(Error::Renderer)?;
            capture
                .invocations
                .as_ref()
                .ok_or(Error::Argument)?
                .evidence(bytes, &mut capture.metadata, &mut physical)?;
        }
        let _ = writeln!(
            capture.metadata,
            "STATUS {} actual operation output image={image} generation={generation}; immutable pre-operation input and prior-target tickets plus immediate post-operation target ticket physically completed and older storage fault verdicts validated; present ancestry not consulted or modified; no pixel contribution claim",
            if capture.prefixes_complete {
                "COMPLETE"
            } else {
                "INCOMPLETE_PREFIX_COVERAGE"
            }
        );
        operation
            .producer
            .complete_operation(&capture.metadata, physical);
        self.gpu
            .destroy_buffer(capture.buffer)
            .map_err(Error::Renderer)?;
        runtime
            .frame_dump
            .as_ref()
            .ok_or(Error::Argument)?
            .write_operation(&operation.producer, operation.sources)
    }
}
