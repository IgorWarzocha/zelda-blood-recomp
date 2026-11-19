//! Bind immutable readback tickets and publish physically completed bytes.
use super::*;
use crate::native::DeviceSession;
use std::borrow::Cow;
impl RecordedImageWriteback {
    pub(in crate::native::replay) fn recorded(&self) -> vk::Recorded {
        match &self.ticket {
            RecordedTicket::Linear(ticket) => ticket.recorded(),
            RecordedTicket::Tiled(ticket) | RecordedTicket::Samples(ticket) => ticket.recorded(),
        }
    }

    pub(in crate::native::replay) fn generation(&self) -> u64 {
        self.generation
    }
    pub(in crate::native) fn retained_bytes(&self) -> u64 {
        self.retained_bytes
    }
    pub(in crate::native) fn bind(
        self,
        batch: vk::SubmittedBatch,
    ) -> Result<ImageWriteback, Error> {
        let ticket = match self.ticket {
            RecordedTicket::Linear(ticket) => {
                Ticket::Linear(batch.bind_readback(ticket).map_err(Error::Renderer)?)
            }
            RecordedTicket::Tiled(ticket) => Ticket::Tiled(
                batch
                    .bind_buffer_readback(ticket)
                    .map_err(Error::Renderer)?,
            ),
            RecordedTicket::Samples(ticket) => Ticket::Samples(
                batch
                    .bind_buffer_readback(ticket)
                    .map_err(Error::Renderer)?,
            ),
        };
        Ok(Writeback {
            ticket,
            _texture_lease: self._texture_lease,
            shadow: self.shadow,
            progress: self.progress,
            generation: self.generation,
            image_generation: self.image_generation,
            written_ranges: self.written_ranges,
            definition: self.definition,
            info: self.info,
            raw_format: self.raw_format,
            subresources: self.subresources,
            sample_planes: self.sample_planes,
            storage: self.storage,
            backing: self.backing,
            serial: self.serial,
            gpu: self.gpu,
            retained_bytes: self.retained_bytes,
            world: self.world,
        })
    }
}

impl ImageWriteback {
    pub(in crate::native) fn retained_bytes(&self) -> u64 {
        self.retained_bytes
    }
    pub(in crate::native) fn submitted(&self) -> vk::Submitted {
        match &self.ticket {
            Ticket::Linear(ticket) => ticket.submitted(),
            Ticket::Tiled(ticket) => ticket.submitted(),
            Ticket::Samples(ticket) => ticket.submitted(),
        }
    }
    pub(in crate::native::replay) fn apply_audited(
        &self,
        runtime: &DeviceSession,
        completed: &vk::Completed,
        audit: Option<&mut crate::native::replay::audit::Audit>,
    ) -> Result<(), Error> {
        if let Ticket::Tiled(ticket) = &self.ticket {
            return self.apply_tiled(runtime, completed, ticket);
        }
        let description = self.definition.desc;
        let allocation = self.definition.layout;
        let mut timing = crate::native::replay::phase_profile::Span::begin(
            "image-canonical",
            "baseline-and-generation",
        );
        timing.resource(self.serial, self.retained_bytes / 2);
        let expected = {
            let state = self.shadow.lock().map_err(|_| Error::Argument)?;
            self.progress.validate(self.generation)?;
            state.bytes.clone()
        };
        let mut storage = expected.as_ref().clone();
        let ticket = match &self.ticket {
            Ticket::Samples(ticket) => {
                ticket
                    .with_ranges(completed, |ranges| -> Result<(), Error> {
                        if ranges.len() != self.sample_planes.len() {
                            return Err(Error::Argument);
                        }
                        let mut samples = std::collections::BTreeMap::new();
                        for ((layer, aspect, spec), raw) in self.sample_planes.iter().zip(ranges) {
                            samples.insert(
                                (*layer, aspect.as_raw()),
                                super::super::multisample::planes_to_grid(description, *spec, raw)?,
                            );
                        }
                        for &(layer, level) in &self.subresources {
                            if level != 0 {
                                return Err(Error::Argument);
                            }
                            let raw;
                            let bytes = if self.info.depth && self.info.stencil {
                                let depth = samples
                                    .remove(&(layer, v::ImageAspectFlags::DEPTH.as_raw()))
                                    .ok_or(Error::Argument)?;
                                let stencil = samples
                                    .remove(&(layer, v::ImageAspectFlags::STENCIL.as_raw()))
                                    .ok_or(Error::Argument)?;
                                Cow::Owned(crate::native::replay::texels::join_depth_stencil(
                                    self.info, &depth, &stencil,
                                )?)
                            } else {
                                let aspect = super::super::multisample::aspects(self.info)[0];
                                raw = samples
                                    .remove(&(layer, aspect.as_raw()))
                                    .ok_or(Error::Argument)?;
                                crate::native::replay::texels::download(self.info, &raw)?
                            };
                            let geometry = allocation
                                .level_geometry(&description, 0, layer)
                                .map_err(texture_error)?;
                            allocation
                                .retile(
                                    &description,
                                    0,
                                    layer,
                                    &bytes,
                                    geometry.row_bytes as usize,
                                    &mut storage,
                                )
                                .map_err(texture_error)?;
                        }
                        if !samples.is_empty() {
                            return Err(Error::Argument);
                        }
                        Ok(())
                    })
                    .map_err(Error::Renderer)??;
                return self.publish(runtime, &expected, storage);
            }
            Ticket::Linear(ticket) => ticket,
            Ticket::Tiled(_) => {
                return Err(Error::Argument.context("raw ticket in converted readback"));
            }
        };
        timing.advance("linear-ticket-map");
        ticket
            .with_ranges(completed, |ranges| {
                timing.advance("native-conversion-retile");
                self.retile_linear(ranges, &mut storage, audit)
            })
            .map_err(Error::Renderer)??;
        timing.advance("canonical-publication");
        self.publish(runtime, &expected, storage)
    }

    fn retile_linear(
        &self,
        ranges: &[&[u8]],
        storage: &mut [u8],
        mut audit: Option<&mut crate::native::replay::audit::Audit>,
    ) -> Result<(), Error> {
        let mut downloaded = ranges.iter().copied();
        let description = self.definition.desc;
        let allocation = self.definition.layout;
        let info = self.info;
        let started = audit.as_deref().and_then(|a| a.readback_start());
        for &(layer, level) in &self.subresources {
            let geometry = allocation
                .level_geometry(&description, level, layer)
                .map_err(texture_error)?;
            let extent = [
                (description.width >> level).max(1),
                (description.height >> level).max(1),
                if description.target == 2 {
                    (description.depth >> level).max(1)
                } else {
                    1
                },
            ];
            let bytes = if info.depth && info.stencil {
                let depth = downloaded.next().ok_or(Error::Argument)?;
                let stencil = downloaded.next().ok_or(Error::Argument)?;
                if let Some(audit) = audit.as_deref_mut() {
                    audit.texture_output(
                        self.serial,
                        self.gpu,
                        info.format,
                        extent,
                        level,
                        layer,
                        "depth",
                        depth,
                        started,
                    );
                    audit.texture_output(
                        self.serial,
                        self.gpu,
                        info.format,
                        extent,
                        level,
                        layer,
                        "stencil",
                        stencil,
                        started,
                    );
                }
                Cow::Owned(crate::native::replay::texels::join_depth_stencil(
                    info, depth, stencil,
                )?)
            } else {
                let raw = downloaded.next().ok_or(Error::Argument)?;
                if let Some(world) = &self.world {
                    world.observe(self.raw_format, extent, level, layer, self.generation, raw)?;
                }
                if let Some(audit) = audit.as_deref_mut() {
                    audit.texture_output(
                        self.serial,
                        self.gpu,
                        self.raw_format,
                        extent,
                        level,
                        layer,
                        "color-or-depth",
                        raw,
                        started,
                    );
                }
                crate::native::replay::texels::download(info, raw)?
            };
            allocation
                .retile(
                    &description,
                    level,
                    layer,
                    &bytes,
                    geometry.row_bytes as usize,
                    storage,
                )
                .map_err(texture_error)?;
        }
        if downloaded.next().is_some() {
            return Err(Error::Argument);
        }
        Ok(())
    }

    fn publish(
        &self,
        runtime: &DeviceSession,
        expected: &Comparison,
        storage: Vec<u8>,
    ) -> Result<(), Error> {
        let mut state = self.shadow.lock().map_err(|_| Error::Argument)?;
        self.progress.validate(self.generation)?;
        if !state.bytes.same(expected) {
            return Err(Error::Argument);
        }
        self.validate_publication_backing(runtime, storage.len())?;
        if let Some(inherited) = &state.inherited {
            let proof = runtime.gpu_write_inherited_ranges(
                self.storage,
                &inherited.bytes,
                expected,
                &storage,
                &self.written_ranges,
                inherited.proof.as_deref(),
            )?;
            let gpu = std::sync::Arc::new(storage);
            let canonical = if inherited.bytes.same(expected) {
                gpu.clone()
            } else {
                let mut canonical = inherited.bytes.as_ref().clone();
                for range in self.written_ranges.iter() {
                    crate::native::virtual_pool::merge_gpu_bytes(
                        &mut canonical[range.clone()],
                        &expected[range.clone()],
                        &gpu[range.clone()],
                    )?;
                }
                if canonical.as_slice() == gpu.as_slice() {
                    gpu.clone()
                } else {
                    std::sync::Arc::new(canonical)
                }
            };
            state.replace_transferred(canonical.into(), gpu.into(), self.image_generation, proof);
        } else {
            runtime.gpu_write_ranges_if_unchanged(
                self.storage,
                &expected,
                &storage,
                &self.written_ranges,
            )?;
            state.replace(std::sync::Arc::new(storage), self.image_generation);
        }
        // Keep the GPU image baseline, not independent CPU bytes. Otherwise a
        // later pending GPU subresource write could absorb a genuine conflict.
        let bytes = match &self.ticket {
            Ticket::Linear(ticket) => ticket.byte_len(),
            Ticket::Tiled(ticket) | Ticket::Samples(ticket) => ticket.byte_len(),
        };
        self.finish_publication(runtime, bytes, expected.len())
    }
}
