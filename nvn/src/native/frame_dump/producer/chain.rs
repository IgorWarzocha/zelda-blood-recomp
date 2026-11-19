//! Selected present's unchanged upstream inputs, not a recursive retained graph.
use super::*;
use crate::native::DeviceSession;

impl CaptureProducer {
    pub(super) fn trace_input_chain(
        &mut self,
        renderer: &Executor,
        runtime: &DeviceSession,
    ) -> Result<(), Error> {
        let mut cursor = 0;
        let mut raw_bytes = self.inputs.iter().try_fold(0u64, |sum, input| {
            sum.checked_add(input.plane.bytes).ok_or(Error::Argument)
        })?;
        let mut seen: HashSet<_> = self
            .inputs
            .iter()
            .map(|i| {
                (
                    i.identity.image,
                    i.identity.write_generation,
                    i.plane.level,
                    i.plane.layer,
                )
            })
            .collect();
        let mut traced = HashSet::new();
        while cursor < self.inputs.len() && traced.len() < super::super::input::IMAGE_LIMIT {
            let identity = self.inputs[cursor].identity.clone();
            cursor += 1;
            if !traced.insert((identity.image, identity.write_generation)) {
                continue;
            }
            let current = renderer.capture_image_generation(identity.image);
            if identity.write_generation.is_none()
                || current.as_ref().ok().copied() != identity.write_generation
            {
                let _ = writeln!(
                    self.text,
                    "chain_input image={} expected_generation={:?} current={current:?} STATUS=INCOMPLETE_CHANGED_OR_RETIRED",
                    identity.image, identity.write_generation
                );
                continue;
            }
            let size = crate::native::texture_layout::layout(&identity.description)
                .map_err(|e| Error::FrameDump(format!("chain input layout: {e:?}")))?
                .size;
            let spans = match runtime.gpu_spans(identity.storage, size) {
                Ok(spans) => spans,
                Err(error) => {
                    let _ = writeln!(
                        self.text,
                        "chain_input image={} STATUS=INCOMPLETE_BACKING_PROVENANCE error={error:?}",
                        identity.image
                    );
                    continue;
                }
            };
            let mut selected = None;
            for span in spans.into_iter().take(16) {
                let facts = match runtime.resource_provenance(span) {
                    Ok(facts) => facts,
                    Err(error) => {
                        let _ = writeln!(
                            self.text,
                            "chain_input image={} STATUS=INCOMPLETE_RANGE_PROVENANCE error={error:?}",
                            identity.image
                        );
                        continue;
                    }
                };
                for writer in facts.writers {
                    let Some(draw) = &writer.producer.native_pipeline else {
                        continue;
                    };
                    if draw.output_generations.iter().any(|&(image, generation)| {
                        image == identity.image && Some(generation) == identity.write_generation
                    }) {
                        selected = Some(writer.producer.clone());
                        break;
                    }
                }
                if selected.is_some() {
                    break;
                }
            }
            let Some(producer) = selected else {
                let _ = writeln!(
                    self.text,
                    "chain_input image={} generation={:?} STATUS=NO_RETAINED_EXACT_IMAGE_PIPELINE_PRODUCER",
                    identity.image, identity.write_generation
                );
                continue;
            };
            let draw = producer.native_pipeline.as_ref().unwrap();
            let block = format!(
                "chain_input image={} generation={:?} selected_producer={producer:#x?}\n",
                identity.image, identity.write_generation
            );
            if self.text.len().saturating_add(block.len()) > 4 * 1024 * 1024 {
                self.text
                    .push_str("chain_status=INCOMPLETE_METADATA_BUDGET\n");
                break;
            }
            self.text.push_str(&block);
            for (source, artifact) in &draw.stages {
                let hex: String = source.iter().map(|b| format!("{b:02x}")).collect();
                let name = format!(
                    "pipeline-{}-{}-{hex}",
                    draw.pipeline,
                    artifact.stage.nvn_index()
                );
                if !self.stages.iter().any(|(old, _)| old == &name) {
                    let _ = writeln!(
                        self.text,
                        "chain_actual_shader label={name} stage={:?} program={:#x?} interface={:#x?} words={} SPIRV=compiler_artifact_before_descriptor_heap_canonicalization",
                        artifact.stage,
                        artifact.program,
                        artifact.interface,
                        artifact.spirv.len()
                    );
                    self.stages.push((name, artifact.clone()));
                }
            }
            self.select_inputs(
                draw,
                identity.image,
                &mut seen,
                &mut raw_bytes,
                super::super::input::InputPolicy::ColorOnly,
            );
        }
        Ok(())
    }
}
