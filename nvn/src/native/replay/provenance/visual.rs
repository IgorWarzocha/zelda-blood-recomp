//! One selected draw's physical inputs, copied before the operation can write.
use super::*;
use std::fmt::Write as _;

pub(in crate::native::replay) struct Capture {
    buffer: u64,
    bytes: u64,
    pipeline: u64,
    ranges: Vec<(String, u64, u64)>,
    outputs: Vec<(u64, u64)>,
    draw_recorded: Option<vk::Recorded>,
    metadata: String,
}

impl Executor {
    pub(in crate::native::replay) fn begin_visual_capture(
        &mut self,
        runtime: &Runtime,
        stages: &[super::super::native_shader::Prepared],
        packet: &vk::graphics::DrawPacket<'_>,
        state: impl FnOnce() -> String,
    ) -> Result<(), Error> {
        if self.visual_capture.is_some()
            || !stages.iter().any(|stage| {
                stage.artifact.stage == shader::native::Stage::Fragment
                    && runtime
                        .frame_dump
                        .as_ref()
                        .is_some_and(|dump| dump.capture_producer_source(stage.identity))
            })
        {
            return Ok(());
        }
        let mut requests = Vec::new();
        for stage in stages {
            let source: String = stage.identity.iter().map(|b| format!("{b:02x}")).collect();
            let label = format!("stage-{}-{source}", stage.artifact.stage.nvn_index());
            requests.push((
                format!("{label}-root"),
                vk::BufferReadback {
                    buffer: stage.state,
                    offset: 0,
                    size: (shader::native::ROOT_WORDS * 4) as u64,
                },
            ));
            for &(bank, request) in &stage.diagnostic_constants {
                requests.push((format!("{label}-cbuf{bank}"), request));
            }
        }
        let mut vertex_bytes = 0;
        for vertex in packet.vertices {
            let size = vertex.size.min(64 * 1024 - vertex_bytes);
            if size == 0 {
                continue;
            }
            vertex_bytes += size;
            requests.push((
                format!("vertex-binding-{}", vertex.binding),
                vk::BufferReadback {
                    buffer: vertex.buffer,
                    offset: vertex.offset,
                    size,
                },
            ));
        }
        if let Some(index) = &packet.index {
            requests.push((
                "index".into(),
                vk::BufferReadback {
                    buffer: index.buffer,
                    offset: index.offset,
                    size: index.size.min(4096),
                },
            ));
        }
        if let Some(indirect) = &packet.indirect {
            requests.push((
                "indirect".into(),
                vk::BufferReadback {
                    buffer: indirect.buffer,
                    offset: indirect.offset,
                    size: 20,
                },
            ));
        }
        let bytes = requests.iter().try_fold(0u64, |total, (_, request)| {
            total.checked_add(request.size).ok_or(Error::Argument)
        })?;
        if bytes == 0 || bytes > 256 * 1024 || requests.len() > 80 {
            return Err(Error::FrameDump(format!(
                "selected physical draw input bounds exceeded bytes={bytes} requests={}",
                requests.len()
            )));
        }
        let buffer = self.id()?;
        self.gpu
            .create_buffer(buffer, bytes)
            .map_err(Error::Renderer)?;
        let mut capture = Capture {
            buffer,
            bytes,
            pipeline: packet.pipeline,
            ranges: Vec::new(),
            outputs: Vec::new(),
            draw_recorded: None,
            metadata: format!(
                "physical_draw_inputs_v1 pipeline={} producer_command={:#x?} epoch={:?} root_bank_prefix_limit=4096 vertex_prefix_total_limit=65536 index_prefix_limit=4096\narea={:?} viewport={:?} scissor={:?} count={} instances={} first={} vertex_offset={} first_instance={} index_kind={:?} indirect_gpu_counts={}\n{}\n",
                packet.pipeline,
                self.producer_command,
                runtime.active_replay_epoch()?,
                packet.area,
                packet.viewport,
                packet.scissor,
                packet.count,
                packet.instances,
                packet.first,
                packet.vertex_offset,
                packet.first_instance,
                packet.index.as_ref().map(|i| i.kind),
                packet.indirect.is_some(),
                state()
            ),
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
            "copies_recorded={:?} bytes={bytes} phase=BEFORE_SELECTED_DRAW",
            self.gpu.recorded()
        );
        self.visual_capture = Some(capture);
        Ok(())
    }

    pub(in crate::native::replay) fn complete_visual_capture_draw(
        &mut self,
        pipeline: u64,
        outputs: &[crate::record::AttachedTexture],
    ) -> Result<(), Error> {
        let Some(capture) = &mut self.visual_capture else {
            return Ok(());
        };
        if capture.draw_recorded.is_some() {
            return Ok(());
        }
        if capture.pipeline != pipeline {
            return Err(Error::Argument);
        }
        capture.draw_recorded = self.gpu.recorded();
        for output in outputs {
            let image = self
                .textures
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
            "draw_recorded={:?} output_generations={:?}",
            capture.draw_recorded, capture.outputs
        );
        Ok(())
    }

    pub(in crate::native) fn capture_visual_input_bytes(
        &mut self,
        selected_inputs: &[(u64, Option<u64>)],
    ) -> Result<Option<(String, Vec<(String, Vec<u8>)>)>, Error> {
        let Some(mut capture) = self.visual_capture.take() else {
            return Ok(None);
        };
        if capture.draw_recorded.is_none()
            || !capture
                .outputs
                .iter()
                .any(|&(image, generation)| selected_inputs.contains(&(image, Some(generation))))
        {
            capture.metadata.push_str("STATUS INCOMPLETE selected present ancestry does not contain the captured draw's exact output generation; no later input bytes substituted\n");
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
        capture.metadata.push_str("STATUS COMPLETE exact selected output generation; private same-draw pre-operation physical copies, physically completed and older shader verdicts validated before CPU observation; not timing acceptance\n");
        self.gpu
            .destroy_buffer(capture.buffer)
            .map_err(Error::Renderer)?;
        Ok(Some((capture.metadata, result)))
    }
}
