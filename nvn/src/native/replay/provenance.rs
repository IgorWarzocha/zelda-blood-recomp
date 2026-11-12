//! Actual recorded producer identity, not a later currently-bound guess.
pub(super) mod visual;
use super::*;
use std::sync::Arc;

impl Executor {
    pub(in crate::native) fn capture_image_generation(&self, image: u64) -> Result<u64, Error> {
        self.gpu
            .texture_write_generation(image)
            .map_err(Error::Renderer)
    }

    pub(in crate::native) fn capture_input_size(
        texture: &crate::native::provenance::ImageIdentity,
    ) -> Result<u64, Error> {
        let desc = texture.description;
        let info = crate::native::texture_layout::format_info(desc.format)
            .map_err(|e| Error::FrameDump(format!("selected input format: {e:?}")))?;
        let bytes = u64::from(desc.width) * u64::from(desc.height) * u64::from(info.block.bytes);
        if desc.target != 1
            || desc.depth != 1
            || desc.levels != 1
            || desc.samples > 1
            || info.block.width != 1
            || info.block.height != 1
            || info.expand_rgb
            || info.depth
            || info.stencil
            || info.conversion != crate::native::texture_layout::Conversion::None
            || bytes > 8 * 1024 * 1024
        {
            return Err(Error::FrameDump(
                "selected input is outside bounded unconverted single-sample 2D mip-zero boundary"
                    .into(),
            ));
        }
        Ok(bytes)
    }

    pub(in crate::native) fn capture_producer_input(
        &mut self,
        texture: &crate::native::provenance::ImageIdentity,
    ) -> Result<Vec<u8>, Error> {
        let expected = texture
            .write_generation
            .ok_or_else(|| Error::FrameDump("input write generation unavailable at draw".into()))?;
        let current = self
            .gpu
            .texture_write_generation(texture.image)
            .map_err(Error::Renderer)?;
        if current != expected {
            return Err(Error::FrameDump(format!(
                "input changed after draw: image={} expected_generation={expected} current_generation={current}",
                texture.image
            )));
        }
        let bytes = Self::capture_input_size(texture)?;
        let data = self
            .gpu
            .download_texture(texture.image, 0, 0)
            .map_err(Error::Renderer)?;
        if data.len() as u64 != bytes
            || self
                .gpu
                .texture_write_generation(texture.image)
                .map_err(Error::Renderer)?
                != expected
        {
            return Err(Error::FrameDump(
                "input readback size or immutable generation changed".into(),
            ));
        }
        Ok(data)
    }

    /// Armed present capture only. Snapshot input identities at this actual
    /// draw, not from whatever happens to be bound when it later presents.
    pub(super) fn capture_native_draw(
        &mut self,
        runtime: &Runtime,
        pipeline: u64,
        stages: &[super::native_shader::Prepared],
        images: &[vk::graphics::ImageBinding],
        outputs: &[crate::record::AttachedTexture],
    ) {
        use crate::native::provenance as p;
        self.producer_native_draw = None;
        if !runtime
            .frame_dump
            .as_ref()
            .is_some_and(|dump| dump.pending())
        {
            return;
        }
        const INPUTS: usize = 64;
        let mut captured = Vec::new();
        for binding in images.iter().take(INPUTS) {
            let texture = binding.view.and_then(|view| {
                self.textures.iter().find_map(|(&serial, gpu)| {
                    let (key, _) = gpu.views.iter().find(|(_, id)| **id == view)?;
                    let texture = runtime.textures.get(&serial)?;
                    Some(p::ImageIdentity {
                        serial,
                        image: gpu.id,
                        write_generation: self.gpu.texture_write_generation(gpu.id).ok(),
                        storage: texture.storage,
                        description: texture.desc,
                        view_key: key.clone(),
                    })
                })
            });
            let mut input = p::ImageInput {
                binding: binding.binding,
                element: binding.element,
                descriptor_kind: stages
                    .iter()
                    .flat_map(|stage| &stage.declarations)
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
                                    .native_draw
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
        self.producer_native_draw = Some(Arc::new(p::NativeDraw {
            pipeline,
            stages: stages
                .iter()
                .map(|stage| (stage.identity, stage.artifact.clone()))
                .collect(),
            outputs: outputs
                .iter()
                .filter_map(|output| {
                    let serial = output.serial.value();
                    self.textures
                        .get(&serial)
                        .map(|texture| (serial, texture.id))
                })
                .collect(),
            output_generations: outputs
                .iter()
                .filter_map(|output| {
                    let image = self.textures.get(&output.serial.value())?.id;
                    Some((image, self.gpu.texture_write_generation(image).ok()?))
                })
                .collect(),
            images: captured,
            omitted_images: images.len().saturating_sub(INPUTS),
        }));
    }

    pub(super) fn producer_fact(
        &self,
        runtime: &Runtime,
    ) -> Arc<crate::native::provenance::Producer> {
        Arc::new(crate::native::provenance::Producer {
            command: self.producer_command,
            compute_key: self.producer_compute_key,
            native_sources: self.producer_native_sources.clone(),
            native_draw: self.producer_native_draw.clone(),
            bound_programs: self.graphics.bound_programs(),
            epoch: runtime.active_replay_epoch().ok(),
            recorded: self.gpu.recorded(),
        })
    }
}
