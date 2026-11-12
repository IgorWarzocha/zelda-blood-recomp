//! Serialization shares frame-dump sidecars, not frame ancestry or selection.
use super::*;
use crate::native::provenance::NativePipeline;

impl CaptureProducer {
    pub(in crate::native) fn from_operation(
        draw: &NativePipeline,
        mut reserved_target_bytes: u64,
    ) -> Result<Self, Error> {
        let &(image, generation) = draw.output_generations.first().ok_or(Error::Argument)?;
        let mut capture = Self {
            text: format!(
                "schema=1 observation=actual_operation_inputs_not_present\nimage_bindings=bound_alternatives_not_executed_descriptor_selection_proof\npre_operation_bindings={draw:#x?}\n"
            ),
            stages: Vec::new(),
            inputs: Vec::new(),
            physical_inputs: Vec::new(),
            source_generation: (image, Some(generation)),
        };
        for (identity, artifact) in &draw.stages {
            let hex: String = identity.iter().map(|b| format!("{b:02x}")).collect();
            let name = format!(
                "pipeline-{}-{}-{hex}",
                draw.pipeline,
                artifact.stage.nvn_index()
            );
            let _ = writeln!(
                capture.text,
                "actual_shader label={name} ABI={} fingerprint={:x?} program={:#x?} interface={:#x?} words={} SPIRV=compiler_artifact_before_descriptor_heap_canonicalization",
                artifact.abi_version,
                artifact.fingerprint,
                artifact.program,
                artifact.interface,
                artifact.spirv.len()
            );
            capture.stages.push((name, artifact.clone()));
        }
        if reserved_target_bytes > super::super::input::RAW_BUDGET {
            return Err(Error::FrameDump(
                "operation target pair exceeds shared raw capture budget".into(),
            ));
        }
        capture.select_inputs(draw, image, &mut HashSet::new(), &mut reserved_target_bytes);
        Ok(capture)
    }

    pub(in crate::native) fn operation_input_requests(
        &self,
        renderer: &Executor,
    ) -> Result<Vec<vk::graphics::TextureReadback>, Error> {
        self.inputs
            .iter()
            .map(|input| {
                let texture = &input.identity;
                if texture.write_generation
                    != Some(renderer.capture_image_generation(texture.image)?)
                {
                    return Err(Error::FrameDump(
                        "operation input changed before recording its private copy".into(),
                    ));
                }
                Ok(vk::graphics::TextureReadback {
                    image: texture.image,
                    level: 0,
                    layer: 0,
                    aspect: vk::graphics::api::ImageAspectFlags::COLOR,
                })
            })
            .collect()
    }

    pub(in crate::native) fn set_operation_inputs(
        &mut self,
        images: Vec<Vec<u8>>,
    ) -> Result<(), Error> {
        if images.len() != self.inputs.len() {
            return Err(Error::FrameDump(
                "operation input ticket count changed".into(),
            ));
        }
        for (input, bytes) in self.inputs.iter_mut().zip(images) {
            let texture = &input.identity;
            if bytes.len() as u64 != super::super::input::byte_size(texture)? {
                return Err(Error::FrameDump(
                    "operation input ticket size changed".into(),
                ));
            }
            let block = crate::native::texture_layout::format_info(texture.description.format)
                .map_err(|e| Error::FrameDump(format!("operation input block: {e:?}")))?
                .block;
            let _ = writeln!(
                self.text,
                "input_readback=CAPTURED_PRE_OPERATION_PRIVATE_TICKET gpu_image={} generation={:?} guest_format={:#x} layout=tightly_packed_storage_blocks block_width={} block_height={} block_bytes={} width={} height={} byte_len={}",
                texture.image,
                texture.write_generation,
                texture.description.format,
                block.width,
                block.height,
                block.bytes,
                texture.description.width,
                texture.description.height,
                bytes.len()
            );
            input.bytes = Some(bytes);
        }
        Ok(())
    }

    pub(in crate::native) fn complete_operation(
        &mut self,
        metadata: &str,
        physical: Vec<(String, Vec<u8>)>,
    ) {
        self.text.push_str(metadata);
        self.physical_inputs = physical;
    }
}
