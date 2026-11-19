//! Serialization shares frame-dump sidecars, not frame ancestry or selection.
use super::*;
use crate::native::provenance::NativePipeline;

impl CaptureProducer {
    pub(in crate::native) fn from_operation(
        draw: &NativePipeline,
        target: (u64, u64),
        mut reserved_target_bytes: u64,
    ) -> Result<Self, Error> {
        let (image, generation) = target;
        if !draw.output_generations.contains(&target) {
            return Err(Error::FrameDump(
                "operation target has no exact pre-operation generation".into(),
            ));
        }
        let mut capture = Self {
            text: format!(
                "schema=2 observation=actual_operation_inputs_not_present\nimage_bindings=bound_alternatives_not_executed_descriptor_selection_proof\npre_operation_bindings={draw:#x?}\n"
            ),
            stages: Vec::new(),
            inputs: Vec::new(),
            physical_inputs: Vec::new(),
            source_generation: (image, Some(generation)),
        };
        capture.text.push_str(super::super::CAPTURE_ALIAS_POLICY);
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
        capture.select_inputs(
            draw,
            image,
            &mut HashSet::new(),
            &mut reserved_target_bytes,
            super::super::input::InputPolicy::OperationSampled,
        );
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
                    level: input.plane.level,
                    layer: input.plane.layer,
                    // Selection qualified this exact color plane/volume or D32 depth view.
                    aspect: texture.native_view.aspect,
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
            if bytes.len() as u64 != input.plane.bytes {
                return Err(Error::FrameDump(
                    "operation input ticket size changed".into(),
                ));
            }
            input.describe_readback(&mut self.text, "CAPTURED_PRE_OPERATION_PRIVATE_TICKET");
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
