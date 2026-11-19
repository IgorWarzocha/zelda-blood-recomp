//! Actual recorded producer identity, not a later currently-bound guess.
use crate::native::DeviceSession;
pub(super) mod visual;
use super::*;
use std::sync::Arc;

impl Executor {
    pub(in crate::native) fn capture_image_generation(&self, image: u64) -> Result<u64, Error> {
        self.gpu
            .texture_write_generation(image)
            .map_err(Error::Renderer)
    }

    pub(in crate::native) fn download_capture_input(
        &mut self,
        image: u64,
        level: u32,
        layer: u32,
    ) -> Result<Vec<u8>, Error> {
        self.gpu
            .download_texture(image, level, layer)
            .map_err(Error::Renderer)
    }

    pub(in crate::native::replay) fn capture_view_identity(
        &self,
        runtime: &DeviceSession,
        view: u64,
    ) -> Option<crate::native::provenance::ImageIdentity> {
        self.memory.images.iter().find_map(|(&serial, gpu)| {
            let (key, view) = gpu.views.iter().find(|(_, native)| native.id == view)?;
            let texture = runtime.shared.textures.get(&serial)?;
            let generation = self.gpu.texture_write_generation(gpu.id).ok();
            Some(crate::native::provenance::ImageIdentity {
                serial,
                image: gpu.id,
                write_generation: generation,
                recorded_writer: gpu
                    .recorded_writer
                    .as_ref()
                    .filter(|writer| {
                        writer.image == gpu.id && Some(writer.write_generation) == generation
                    })
                    .cloned(),
                storage: texture.storage,
                description: texture.desc,
                native_format: gpu.native_format,
                native_view: (&view.specification).into(),
                view_key: key.diagnostic_bytes(),
            })
        })
    }

    /// Armed present capture only. Snapshot input identities at this actual
    /// operation, not from whatever happens to be bound when it later presents.
    pub(super) fn capture_native_pipeline(
        &mut self,
        runtime: &DeviceSession,
        pipeline: u64,
        stages: &[super::native_shader::Prepared],
        images: &[vk::graphics::ImageBinding],
        outputs: &[crate::record::AttachedTexture],
    ) {
        self.producer_native_pipeline = None;
        if !runtime
            .frame_dump
            .as_ref()
            .is_some_and(|dump| dump.pending())
        {
            return;
        }
        let captured = self.native_pipeline_snapshot(runtime, pipeline, stages, images, outputs);
        self.capture_image_writer_identities(&captured);
        self.producer_native_pipeline = Some(captured);
    }

    fn capture_image_writer_identities(
        &mut self,
        pipeline: &crate::native::provenance::NativePipeline,
    ) {
        // Scene companions may have changed outputs before this boundary.
        // A post-operation prefix may also include diagnostic readback work.
        let prefix = (!self.gpu.scene_enabled())
            .then(|| self.gpu.recorded())
            .flatten();
        let command = self.producer_command;
        for &(serial, image) in &pipeline.outputs {
            let owner = self.operation_textures.owner(serial);
            let generation = pipeline
                .output_generations
                .iter()
                .find_map(|&(id, generation)| (id == image).then_some(generation));
            let current = self.gpu.texture_write_generation(image).ok();
            let Some(texture) = self.memory.images.get_mut(&serial) else {
                continue;
            };
            texture.recorded_writer = None;
            let Some((generation, prefix)) = generation.zip(prefix) else {
                continue;
            };
            if owner != serial || texture.id != image || current != Some(generation) {
                continue;
            }
            texture.recorded_writer = Some(Arc::new(crate::native::provenance::ImageProducer {
                image,
                write_generation: generation,
                command,
                pipeline: pipeline.pipeline,
                native_sources: pipeline
                    .stages
                    .iter()
                    .map(|(identity, artifact)| (artifact.stage, *identity))
                    .collect(),
                observed_post_operation_prefix: prefix,
            }));
        }
    }

    pub(super) fn native_pipeline_snapshot(
        &self,
        runtime: &DeviceSession,
        pipeline: u64,
        stages: &[super::native_shader::Prepared],
        images: &[vk::graphics::ImageBinding],
        outputs: &[crate::record::AttachedTexture],
    ) -> Arc<crate::native::provenance::NativePipeline> {
        use crate::native::provenance as p;
        const INPUTS: usize = 64;
        let mut captured = Vec::new();
        for binding in images.iter().take(INPUTS) {
            let texture = binding
                .view
                .and_then(|view| self.capture_view_identity(runtime, view));
            let mut input = p::ImageInput {
                binding: binding.binding,
                element: binding.element,
                guest_texture_handle: stages.iter().find_map(|stage| {
                    stage.diagnostic_image_handle(binding.binding, binding.element)
                }),
                descriptor_kind: stages
                    .iter()
                    .flat_map(|stage| stage.declarations.iter())
                    .find(|declaration| declaration.binding == binding.binding)
                    .map(|declaration| declaration.kind.as_raw()),
                view: binding.view,
                sampler: binding.sampler,
                texture,
                writers: Vec::new(),
                omitted_writers: 0,
                omitted_spans: 0,
                provenance_error: None,
            };
            if let Some(texture) = &input.texture {
                let facts = (|| -> Result<(), Error> {
                    let size = crate::native::texture_layout::layout(&texture.description)
                        .map_err(|e| Error::FrameDump(format!("sampled input layout: {e:?}")))?
                        .size;
                    let spans = runtime.gpu_spans(texture.storage, size)?;
                    input.omitted_spans = spans.len().saturating_sub(16);
                    for span in spans.into_iter().take(16) {
                        let facts = runtime.resource_provenance(span)?;
                        input.omitted_writers += facts.omitted_writers;
                        for writer in facts.writers {
                            if input.writers.len() == 4 {
                                input.omitted_writers += 1;
                                continue;
                            }
                            input.writers.push(p::ImageWriter {
                                span: writer.span,
                                kind: writer.kind,
                                command: writer.producer.command,
                                pipeline: writer
                                    .producer
                                    .native_pipeline
                                    .as_ref()
                                    .map(|draw| draw.pipeline),
                                native_sources: writer.producer.native_sources.clone(),
                                recorded: writer.producer.recorded,
                            });
                        }
                    }
                    Ok(())
                })();
                if let Err(error) = facts {
                    input.provenance_error = Some(format!("{error:?}"));
                }
            }
            captured.push(input);
        }
        Arc::new(p::NativePipeline {
            pipeline,
            stages: stages
                .iter()
                .map(|stage| (stage.identity, stage.artifact.clone()))
                .collect(),
            outputs: outputs
                .iter()
                .filter_map(|output| {
                    let serial = output.serial.value();
                    self.memory
                        .images
                        .get(&serial)
                        .map(|texture| (serial, texture.id))
                })
                .collect(),
            output_generations: outputs
                .iter()
                .filter_map(|output| {
                    let image = self.memory.images.get(&output.serial.value())?.id;
                    Some((image, self.gpu.texture_write_generation(image).ok()?))
                })
                .collect(),
            images: captured,
            omitted_images: images.len().saturating_sub(INPUTS),
        })
    }

    pub(super) fn producer_fact(
        &self,
        runtime: &DeviceSession,
    ) -> Arc<crate::native::provenance::Producer> {
        Arc::new(crate::native::provenance::Producer {
            command: self.producer_command,
            compute_key: self.producer_compute_key,
            native_sources: self.producer_native_sources.clone(),
            native_pipeline: self.producer_native_pipeline.clone(),
            bound_programs: self.active.graphics.bound_programs(),
            epoch: runtime.active_replay_epoch().ok(),
            recorded: self.gpu.recorded(),
        })
    }
}
