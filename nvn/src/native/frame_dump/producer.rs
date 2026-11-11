//! Selected-source producer evidence from immutable replay history. No GPU work.
use super::*;
use crate::native::{Runtime, replay::Executor};
use std::{collections::HashSet, fmt::Write as _, path::Path, sync::Arc};

pub(in crate::native) struct CaptureProducer {
    text: String,
    stages: Vec<(String, Arc<shader::native::Artifact>)>,
}

impl Executor {
    pub(in crate::native) fn capture_source_provenance(
        &self,
        runtime: &Runtime,
        source: &Source,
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
                "schema=1 observation=selected_present_source_not_scanout\nsource_gpu_image={} texture_serial={} guest_storage={:#x} description={:?}\nhistory=latest_overlapping_backing_writers_not_per_texel_final_store_proof\ninput_identities_and_writer_facts=immutable_at_actual_native_draw\ninput_contents=not_captured no_extra_input_download_or_wait\nomitted_source_spans={}\n",
                source.image,
                source.serial,
                texture.storage,
                texture.desc,
                spans.len().saturating_sub(16)
            ),
            stages: Vec::new(),
        };
        result.text.push_str(
            "image_bindings=bound_alternatives_not_proof_of_executed_descriptor_selection\n",
        );
        let mut seen = HashSet::new();
        let mut artifacts = HashSet::new();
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
                let Some(draw) = &writer.producer.native_draw else {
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
        let _ = writeln!(
            result.text,
            "captured_shader_artifacts={} metadata_complete_within_reported_history_limits=true",
            result.stages.len()
        );
        Ok(result)
    }
}

impl CaptureProducer {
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
