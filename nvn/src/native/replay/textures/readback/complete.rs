//! Bind immutable readback tickets and publish physically completed bytes.
use super::*;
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
            description: self.description,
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
        runtime: &Runtime,
        completed: &vk::Completed,
        mut audit: Option<&mut crate::native::replay::audit::Audit>,
    ) -> Result<(), Error> {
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
                                super::super::multisample::planes_to_grid(
                                    self.description,
                                    *spec,
                                    raw,
                                )?,
                            );
                        }
                        for &(layer, level) in &self.subresources {
                            if level != 0 {
                                return Err(Error::Argument);
                            }
                            let bytes = if self.info.depth && self.info.stencil {
                                let depth = samples
                                    .remove(&(layer, v::ImageAspectFlags::DEPTH.as_raw()))
                                    .ok_or(Error::Argument)?;
                                let stencil = samples
                                    .remove(&(layer, v::ImageAspectFlags::STENCIL.as_raw()))
                                    .ok_or(Error::Argument)?;
                                crate::native::replay::texels::join_depth_stencil(
                                    self.info, &depth, &stencil,
                                )?
                            } else {
                                let aspect = super::super::multisample::aspects(self.info)[0];
                                let raw = samples
                                    .remove(&(layer, aspect.as_raw()))
                                    .ok_or(Error::Argument)?;
                                crate::native::replay::texels::download(self.info, raw)?
                            };
                            let geometry = layout::level_geometry(&self.description, 0, layer)
                                .map_err(texture_error)?;
                            layout::retile(
                                &self.description,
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
            Ticket::Tiled(ticket) => {
                timing.advance("tiled-read-and-merge");
                ticket
                    .with_ranges(completed, |ranges| -> Result<(), Error> {
                        let [bytes] = ranges else {
                            return Err(Error::Argument);
                        };
                        if bytes.len() != storage.len() {
                            return Err(Error::Argument);
                        }
                        // Raw scratch contains complete selected mip/layers, but
                        // only declared texels become canonical. Never publish its
                        // zero padding or unwritten slices over independent CPU bytes.
                        for range in self.written_ranges.iter() {
                            storage[range.clone()].copy_from_slice(&bytes[range.clone()]);
                        }
                        Ok(())
                    })
                    .map_err(Error::Renderer)??;
                timing.advance("canonical-publication");
                return self.publish(runtime, &expected, storage);
            }
        };
        timing.advance("linear-ticket-read");
        let mut downloaded = ticket.read(completed).map_err(Error::Renderer)?.into_iter();
        let description = self.description;
        let info = self.info;
        let started = audit.as_deref().and_then(|a| a.readback_start());
        timing.advance("native-conversion-retile");
        for &(layer, level) in &self.subresources {
            let geometry =
                layout::level_geometry(&description, level, layer).map_err(texture_error)?;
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
                        &depth,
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
                        &stencil,
                        started,
                    );
                }
                crate::native::replay::texels::join_depth_stencil(info, &depth, &stencil)?
            } else {
                let raw = downloaded.next().ok_or(Error::Argument)?;
                if let Some(world) = &self.world {
                    world.observe(self.raw_format, extent, level, layer, self.generation, &raw)?;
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
                        &raw,
                        started,
                    );
                }
                crate::native::replay::texels::download(info, raw)?
            };
            layout::retile(
                &description,
                level,
                layer,
                &bytes,
                geometry.row_bytes as usize,
                &mut storage,
            )
            .map_err(texture_error)?;
        }
        if downloaded.next().is_some() {
            return Err(Error::Argument);
        }
        timing.advance("canonical-publication");
        self.publish(runtime, &expected, storage)
    }

    fn publish(
        &self,
        runtime: &Runtime,
        expected: &std::sync::Arc<Vec<u8>>,
        storage: Vec<u8>,
    ) -> Result<(), Error> {
        let mut state = self.shadow.lock().map_err(|_| Error::Argument)?;
        self.progress.validate(self.generation)?;
        if !std::sync::Arc::ptr_eq(&state.bytes, expected) {
            return Err(Error::Argument);
        }
        let current = runtime.gpu_spans(self.storage, storage.len() as u64)?;
        if current.len() != self.backing.len()
            || current
                .iter()
                .zip(self.backing.iter())
                .any(|(current, original)| {
                    current.serial != original.serial
                        || current.offset != original.offset
                        || current.size != original.size
                        || current.cpu_address != original.cpu_address
                })
        {
            return Err(Error::Unsupported(
                "image canonical publication backing changed after recording".into(),
            ));
        }
        if let Some(inherited) = &state.inherited {
            let changed = changed_gpu_ranges(expected, &storage, &self.written_ranges)?;
            let proof = runtime.gpu_write_inherited_ranges(
                self.storage,
                &inherited.bytes,
                &storage,
                &changed,
                inherited.proof.as_deref(),
            )?;
            let gpu = std::sync::Arc::new(storage);
            let canonical = if std::sync::Arc::ptr_eq(&inherited.bytes, expected) {
                gpu.clone()
            } else {
                let mut canonical = inherited.bytes.as_ref().clone();
                for range in &changed {
                    canonical[range.clone()].copy_from_slice(&gpu[range.clone()]);
                }
                if canonical.as_slice() == gpu.as_slice() {
                    gpu.clone()
                } else {
                    std::sync::Arc::new(canonical)
                }
            };
            state.replace_transferred(canonical, gpu, self.image_generation, proof);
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
        self.progress.finish(self.generation)?;
        let bytes = match &self.ticket {
            Ticket::Linear(ticket) => ticket.byte_len(),
            Ticket::Tiled(ticket) | Ticket::Samples(ticket) => ticket.byte_len(),
        };
        super::super::traffic::readback(bytes);
        super::super::traffic::materialized(runtime, self.storage, expected.len() as u64);
        Ok(())
    }
}

/// A view copy is not a guest store to every texel. Preserve bytes unchanged
/// from the producer's native input even when its canonical witness differs.
fn changed_gpu_ranges(
    before: &[u8],
    after: &[u8],
    coverage: &[std::ops::Range<usize>],
) -> Result<Vec<std::ops::Range<usize>>, Error> {
    if before.len() != after.len() {
        return Err(Error::Argument);
    }
    let mut changed: Vec<std::ops::Range<usize>> = Vec::new();
    for range in coverage {
        if range.start > range.end || range.end > before.len() {
            return Err(Error::Argument);
        }
        let mut at = range.start;
        while at < range.end {
            if before[at] == after[at] {
                at += 1;
                continue;
            }
            let lo = at;
            at += 1;
            while at < range.end && before[at] != after[at] {
                at += 1;
            }
            if let Some(last) = changed.last_mut().filter(|last| last.end == lo) {
                last.end = at;
            } else {
                changed.push(lo..at);
            }
        }
    }
    Ok(changed)
}
