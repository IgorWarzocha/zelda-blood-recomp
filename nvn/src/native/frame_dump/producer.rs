//! Selected-source producer evidence; optional exact-input readback is explicit.
mod chain;
use super::*;
use crate::native::{Runtime, replay::Executor};
use std::{collections::HashSet, fmt::Write as _, path::Path, sync::Arc};

pub(in crate::native) struct CaptureProducer {
    text: String,
    stages: Vec<(String, Arc<shader::native::Artifact>)>,
    inputs: Vec<CaptureInput>,
    physical_inputs: Vec<(String, Vec<u8>)>,
    source_generation: (u64, Option<u64>),
}

struct CaptureInput {
    identity: crate::native::provenance::ImageIdentity,
    pipeline: u64,
    binding: u32,
    bytes: Option<Vec<u8>>,
}

impl Executor {
    pub(in crate::native) fn capture_source_provenance(
        &self,
        runtime: &Runtime,
        source: &Source,
        inputs: bool,
    ) -> Result<CaptureProducer, Error> {
        let texture = runtime
            .textures
            .get(&source.serial)
            .ok_or(Error::Object(source.serial))?;
        let size = crate::native::texture_layout::layout(&texture.desc)
            .map_err(|e| Error::FrameDump(format!("present source layout: {e:?}")))?
            .size;
        let spans = runtime.gpu_spans(texture.storage, size)?;
        let mut result = CaptureProducer {
            text: format!(
                "schema=1 observation=selected_present_source_not_scanout\nsource_gpu_image={} texture_serial={} guest_storage={:#x} description={:?}\nhistory=latest_overlapping_backing_writers_not_per_texel_final_store_proof\ninput_identities_and_writer_facts=immutable_at_actual_native_pipeline\ninput_contents=optional_selected_producer_chain enabled={inputs} max_inputs=8 max_total_raw_bytes=67108864\nomitted_source_spans={}\n",
                source.image,
                source.serial,
                texture.storage,
                texture.desc,
                spans.len().saturating_sub(16)
            ),
            stages: Vec::new(),
            inputs: Vec::new(),
            physical_inputs: Vec::new(),
            source_generation: (
                source.image,
                Some(self.capture_image_generation(source.image)?),
            ),
        };
        result.text.push_str(
            "image_bindings=bound_alternatives_not_proof_of_executed_descriptor_selection\n",
        );
        let mut seen = HashSet::new();
        let mut artifacts = HashSet::new();
        let mut selected_inputs = false;
        const TEXT_BUDGET: usize = 4 * 1024 * 1024;
        for span in spans.into_iter().take(16) {
            let facts = runtime.resource_provenance(span)?;
            let _ = writeln!(
                result.text,
                "source_span={span:#x?} omitted_writers={} queued_inputs={:#x?}",
                facts.omitted_writers, facts.queued_inputs
            );
            for writer in facts.writers {
                if !seen.insert(Arc::as_ptr(&writer.producer) as usize) {
                    continue;
                }
                let block = format!("writer={writer:#x?}\n");
                if result.text.len().saturating_add(block.len()) > TEXT_BUDGET {
                    result.text.push_str(
                        "TRUNCATED producer_metadata_budget=4194304 further_writers_omitted=true\n",
                    );
                    return Ok(result);
                }
                result.text.push_str(&block);
                let Some(draw) = &writer.producer.native_pipeline else {
                    continue;
                };
                let matches_image = draw.outputs.iter().any(|&(_, image)| image == source.image);
                let _ = writeln!(
                    result.text,
                    "writer_pipeline={} actual_output_image_match={matches_image}",
                    draw.pipeline
                );
                if !matches_image {
                    continue;
                }
                if inputs && !selected_inputs {
                    selected_inputs = true;
                    for binding in &draw.images {
                        if binding.descriptor_kind != Some(2) {
                            continue;
                        }
                        let Some(texture) = &binding.texture else {
                            continue;
                        };
                        // The requested diagnostic boundary is the exact B10
                        // mip-zero 2D input, not arbitrary depth/array aliases.
                        if texture.image == source.image
                            || draw
                                .outputs
                                .iter()
                                .any(|&(_, image)| image == texture.image)
                            || !texture
                                .view_key
                                .starts_with(b"B10G11R11_UFLOAT_PACK32/TYPE_2D/0/1/0/1/")
                        {
                            continue;
                        }
                        result.inputs.push(CaptureInput {
                            identity: texture.clone(),
                            pipeline: draw.pipeline,
                            binding: binding.binding,
                            bytes: None,
                        });
                        break;
                    }
                    if result.inputs.is_empty() {
                        result.text.push_str("input_readback=NOT_CAPTURED latest_matching_writer_has_no_eligible_nonalias_B10_input\n");
                    }
                }
                for (identity, artifact) in &draw.stages {
                    if !artifacts.insert((draw.pipeline, artifact.fingerprint)) {
                        continue;
                    }
                    let hex: String = identity.iter().map(|b| format!("{b:02x}")).collect();
                    let name = format!(
                        "pipeline-{}-{}-{hex}",
                        draw.pipeline,
                        artifact.stage.nvn_index()
                    );
                    let manifest = format!(
                        "actual_shader label={name} stage={:?} ABI={} fingerprint={:x?} program={:#x?} interface={:#x?} words={} SPIRV=compiler_artifact_before_descriptor_heap_canonicalization\n",
                        artifact.stage,
                        artifact.abi_version,
                        artifact.fingerprint,
                        artifact.program,
                        artifact.interface,
                        artifact.spirv.len()
                    );
                    if result.text.len().saturating_add(manifest.len()) > TEXT_BUDGET {
                        result.text.push_str("TRUNCATED producer_metadata_budget=4194304 further_shader_metadata_omitted=true\n");
                        return Ok(result);
                    }
                    result.text.push_str(&manifest);
                    result.stages.push((name, artifact.clone()));
                }
            }
        }
        if inputs {
            result.trace_input_chain(self, runtime)?;
        }
        let _ = writeln!(
            result.text,
            "captured_shader_artifacts={} metadata_complete_within_reported_history_limits=true",
            result.stages.len()
        );
        Ok(result)
    }
}

impl CaptureProducer {
    fn selected_generations(&self) -> Vec<(u64, Option<u64>)> {
        std::iter::once(self.source_generation)
            .chain(
                self.inputs
                    .iter()
                    .map(|input| (input.identity.image, input.identity.write_generation)),
            )
            .collect()
    }

    pub(in crate::native) fn matches_physical_capture(&self, renderer: &Executor) -> bool {
        renderer.visual_capture_matches(&self.selected_generations())
    }

    pub(in crate::native) fn capture_inputs(&mut self, renderer: &mut Executor) {
        for input in &mut self.inputs {
            let started = Instant::now();
            let _ = writeln!(
                self.text,
                "input_readback_begin pipeline={} binding={} identity={:#x?} max_inputs=8 shared_raw_budget=67108864 extra_consumer_waits_at_most=8",
                input.pipeline, input.binding, input.identity
            );
            match super::input::read(renderer, &input.identity) {
                Ok(bytes) => {
                    let _ = writeln!(
                        self.text,
                        "input_readback=CAPTURED gpu_image={} generation={} guest_format={:#x} layout=tightly_packed_rows width={} height={} byte_len={} elapsed_us={}",
                        input.identity.image,
                        input.identity.write_generation.unwrap(),
                        input.identity.description.format,
                        input.identity.description.width,
                        input.identity.description.height,
                        bytes.len(),
                        started.elapsed().as_micros()
                    );
                    input.bytes = Some(bytes);
                }
                Err(error) => {
                    let _ = writeln!(
                        self.text,
                        "input_readback=INCOMPLETE error={error:?} elapsed_us={}",
                        started.elapsed().as_micros()
                    );
                }
            }
        }
        let selected = self.selected_generations();
        match renderer.capture_visual_input_bytes(&selected) {
            Ok(Some((metadata, bytes))) => {
                self.text.push_str(&metadata);
                self.physical_inputs = bytes;
            }
            Ok(None) => self.text.push_str(
                "physical_draw_inputs=NOT_CAPTURED no selected producer operation was armed\n",
            ),
            Err(error) => {
                let _ = writeln!(self.text, "physical_draw_inputs=INCOMPLETE error={error:?}");
            }
        }
    }

    pub(super) fn write(&self, raw_path: &Path) -> std::io::Result<()> {
        let write = |suffix: &str, bytes: &[u8]| -> std::io::Result<()> {
            let mut path = raw_path.as_os_str().to_os_string();
            path.push(suffix);
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(PathBuf::from(path))?;
            std::io::Write::write_all(&mut file, bytes)
        };
        write(".producer.txt", self.text.as_bytes())?;
        for (label, bytes) in &self.physical_inputs {
            write(&format!(".physical-{label}.bin"), bytes)?;
        }
        for input in &self.inputs {
            if let Some(bytes) = &input.bytes {
                write(
                    &if input.identity.description.format == 0x3f {
                        format!(
                            ".input-image-{}-generation-{}.b10g11r11.raw",
                            input.identity.image,
                            input.identity.write_generation.unwrap()
                        )
                    } else {
                        format!(
                            ".input-image-{}-generation-{}.format-{:x}.raw",
                            input.identity.image,
                            input.identity.write_generation.unwrap(),
                            input.identity.description.format
                        )
                    },
                    bytes,
                )?;
            }
        }
        // Compiler Arcs are already retained by real replay. Only selected,
        // exact-output producer stages are serialized, never invented shaders.
        let mut bytes_written = 0usize;
        for (name, artifact) in &self.stages {
            bytes_written = bytes_written.saturating_add(artifact.spirv.len().saturating_mul(4));
            if bytes_written > 32 * 1024 * 1024 {
                return Err(std::io::Error::other(
                    "selected producer SPIR-V exceeds 32 MiB capture budget",
                ));
            }
            let bytes: Vec<_> = artifact
                .spirv
                .iter()
                .flat_map(|word| word.to_le_bytes())
                .collect();
            write(&format!(".{name}.spv"), &bytes)?;
        }
        Ok(())
    }
}
