//! One selected operation's physical inputs, copied before the operation can write.
use super::*;
use crate::native::DeviceSession;
use std::fmt::Write as _;
pub(in crate::native::replay) mod invocations;
mod operation;

pub(in crate::native::replay) struct Capture {
    buffer: u64,
    bytes: u64,
    pipeline: u64,
    ranges: Vec<(String, u64, u64)>,
    outputs: Vec<(u64, u64)>,
    operation_recorded: Option<vk::Recorded>,
    metadata: String,
    prefixes_complete: bool,
    operation: Option<operation::Operation>,
    invocations: Option<invocations::Invocations>,
}

impl Executor {
    pub(in crate::native) fn visual_capture_matches(
        &self,
        selected: &[(u64, Option<u64>)],
    ) -> bool {
        self.visual_capture.as_ref().is_some_and(|capture| {
            capture.operation_recorded.is_some()
                && capture.outputs.iter().any(|&(image, generation)| {
                    selected.contains(&(image, Some(generation)))
                        && self.capture_image_generation(image).ok() == Some(generation)
                })
        })
    }

    pub(in crate::native) fn visual_capture_recorded(&self) -> bool {
        self.visual_capture
            .as_ref()
            .is_some_and(|capture| capture.operation_recorded.is_some())
    }

    fn retire_stale_visual_capture(&mut self) -> Result<(), Error> {
        let stale = self.visual_capture.as_ref().is_some_and(|capture| {
            capture.operation_recorded.is_some()
                && !capture.outputs.is_empty()
                && capture.outputs.iter().all(|&(image, generation)| {
                    self.capture_image_generation(image).ok() != Some(generation)
                })
        });
        if stale {
            let capture = self.visual_capture.take().ok_or(Error::Argument)?;
            self.gpu
                .destroy_buffer(capture.buffer)
                .map_err(Error::Renderer)?;
        }
        Ok(())
    }

    pub(in crate::native::replay) fn begin_visual_capture(
        &mut self,
        runtime: &DeviceSession,
        stages: &[super::super::native_shader::Prepared],
        packet: &vk::graphics::DrawPacket<'_>,
        color_formats: &[vk::graphics::api::Format],
        outputs: &[crate::record::AttachedTexture],
        invocations: Option<invocations::Invocations>,
        state: impl FnOnce() -> String,
    ) -> Result<(), Error> {
        use crate::native::frame_dump::physical;
        self.retire_stale_visual_capture()?;
        if self.visual_capture.is_some()
            || !runtime
                .frame_dump
                .as_ref()
                .is_some_and(|dump| dump.capture_producer_inputs_pending())
        {
            return Ok(());
        }
        if let Some(dump) = runtime
            .frame_dump
            .as_ref()
            .filter(|dump| dump.operation_pending())
        {
            let sources: Vec<_> = stages.iter().map(|stage| stage.identity).collect();
            if !dump.operation_accepts_launch(packet.instances, packet.indirect.is_some())
                || !dump.operation_accepts_sources(&sources)?
            {
                return Ok(());
            }
        }
        let physical_stages: Vec<_> = stages
            .iter()
            .map(|stage| physical::Stage {
                identity: stage.identity,
                stage: stage.artifact.stage,
                state: stage.state,
                constants: &stage.diagnostic_constants,
            })
            .collect();
        let Some(plan) = physical::Plan::from_draw(
            runtime,
            &physical_stages,
            packet,
            color_formats,
            self.producer_command,
            state,
        )?
        else {
            return Ok(());
        };
        self.record_visual_plan(plan)?;
        let operation = self.prepare_operation_capture(runtime, stages, packet, outputs)?;
        self.visual_capture
            .as_mut()
            .ok_or(Error::Argument)?
            .operation = operation;
        if let Some(invocations) = invocations {
            let capture = self.visual_capture.as_mut().ok_or(Error::Argument)?;
            if capture.operation.is_none() {
                return Err(Error::FrameDump(
                    "vertex invocation capture requires an exact operation capture".into(),
                ));
            }
            invocations.describe(&mut capture.metadata)?;
            capture.invocations = Some(invocations);
        }
        Ok(())
    }

    pub(in crate::native::replay) fn begin_visual_compute_capture(
        &mut self,
        runtime: &DeviceSession,
        shader: &super::super::native_shader::Prepared,
        pipeline: u64,
        groups: [u32; 3],
        indirect: Option<vk::graphics::IndirectBuffer>,
    ) -> Result<(), Error> {
        use crate::native::frame_dump::physical;
        self.retire_stale_visual_capture()?;
        if self.visual_capture.is_some()
            || !runtime
                .frame_dump
                .as_ref()
                .is_some_and(|dump| dump.capture_producer_source(shader.identity))
        {
            return Ok(());
        }
        let stage = physical::Stage {
            identity: shader.identity,
            stage: shader.artifact.stage,
            state: shader.state,
            constants: &shader.diagnostic_constants,
        };
        let Some(plan) = physical::Plan::from_compute(
            runtime,
            stage,
            pipeline,
            self.producer_command,
            groups,
            indirect.as_ref(),
        )?
        else {
            return Ok(());
        };
        self.record_visual_plan(plan)
    }

    fn record_visual_plan(
        &mut self,
        plan: crate::native::frame_dump::physical::Plan,
    ) -> Result<(), Error> {
        use crate::native::frame_dump::physical;
        let physical::Plan {
            requests,
            bytes,
            pipeline,
            metadata,
            prefixes_complete,
        } = plan;
        let buffer = self.id()?;
        self.gpu
            .create_buffer(buffer, bytes)
            .map_err(Error::Renderer)?;
        let mut capture = Capture {
            buffer,
            bytes,
            pipeline,
            ranges: Vec::new(),
            outputs: Vec::new(),
            operation_recorded: None,
            metadata,
            prefixes_complete,
            operation: None,
            invocations: None,
        };
        let mut offset = 0;
        for (label, request) in requests {
            let _ = writeln!(
                capture.metadata,
                "input label={label} source={request:?} private_buffer={buffer} private_offset={offset} prefix_bytes={}",
                request.size
            );
            self.gpu
                .copy_buffer(request.buffer, request.offset, buffer, offset, request.size)
                .map_err(Error::Renderer)?;
            capture.ranges.push((label, offset, request.size));
            offset += request.size;
        }
        let _ = writeln!(
            capture.metadata,
            "copies_recorded={:?} bytes={bytes} phase=BEFORE_SELECTED_OPERATION",
            self.gpu.recorded()
        );
        self.visual_capture = Some(capture);
        Ok(())
    }

    pub(in crate::native::replay) fn complete_visual_capture_operation(
        &mut self,
        pipeline: u64,
        outputs: &[crate::record::AttachedTexture],
    ) -> Result<(), Error> {
        let Some(capture) = &mut self.visual_capture else {
            return Ok(());
        };
        if capture.operation_recorded.is_some() {
            return Ok(());
        }
        if capture.pipeline != pipeline {
            return Err(Error::Argument);
        }
        capture.operation_recorded = self.gpu.recorded();
        for output in outputs {
            let image = self
                .memory
                .images
                .get(&output.serial.value())
                .ok_or(Error::Object(output.serial.value()))?
                .id;
            capture.outputs.push((
                image,
                self.gpu
                    .texture_write_generation(image)
                    .map_err(Error::Renderer)?,
            ));
        }
        let _ = writeln!(
            capture.metadata,
            "operation_recorded={:?} output_generations={:?}",
            capture.operation_recorded, capture.outputs
        );
        Ok(())
    }

    pub(in crate::native) fn capture_visual_input_bytes(
        &mut self,
        selected_inputs: &[(u64, Option<u64>)],
    ) -> Result<Option<(String, Vec<(String, Vec<u8>)>)>, Error> {
        let matches = self.visual_capture_matches(selected_inputs);
        let Some(mut capture) = self.visual_capture.take() else {
            return Ok(None);
        };
        if !matches {
            capture.metadata.push_str("STATUS INCOMPLETE selected present ancestry does not contain the captured operation's exact output generation; no later input bytes substituted\n");
            self.gpu
                .destroy_buffer(capture.buffer)
                .map_err(Error::Renderer)?;
            return Ok(Some((capture.metadata, Vec::new())));
        }
        // Called only after present admission validated every older immutable
        // fault verdict. The private prefix cannot be overwritten by guests.
        let bytes = self
            .gpu
            .download_range(capture.buffer, 0, capture.bytes)
            .map_err(Error::Renderer)?;
        let mut result = Vec::new();
        for (label, offset, size) in capture.ranges {
            let start = usize::try_from(offset).map_err(|_| Error::Argument)?;
            let end = usize::try_from(offset + size).map_err(|_| Error::Argument)?;
            result.push((
                label,
                bytes.get(start..end).ok_or(Error::Argument)?.to_vec(),
            ));
        }
        let _ = writeln!(
            capture.metadata,
            "STATUS {} exact selected output generation; private pre-operation physical copies completed and older shader verdicts validated before CPU observation; not timing acceptance",
            if capture.prefixes_complete {
                "COMPLETE"
            } else {
                "INCOMPLETE_PREFIX_COVERAGE"
            }
        );
        self.gpu
            .destroy_buffer(capture.buffer)
            .map_err(Error::Renderer)?;
        Ok(Some((capture.metadata, result)))
    }
}
