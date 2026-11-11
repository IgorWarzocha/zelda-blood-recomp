//! Record image downloads and their exact mip/layer/slice coverage.
use super::*;
impl Executor {
    pub(in crate::native::replay) fn texture_written(
        &mut self,
        runtime: &Runtime,
        attached: AttachedTexture,
    ) -> Result<(), Error> {
        let serial = attached.serial.value();
        self.texture_writes(runtime, serial, std::slice::from_ref(&attached))
    }

    pub(in crate::native::replay) fn textures_written(
        &mut self,
        runtime: &Runtime,
        writes: &[AttachedTexture],
    ) -> Result<(), Error> {
        let mut index = 0;
        while index < writes.len() {
            let attached = writes[index];
            let serial = attached.serial.value();
            if runtime
                .textures
                .get(&serial)
                .is_some_and(|t| t.desc.target == 2)
            {
                // Batch adjacent slices without reordering other backing writers.
                let end = index
                    + writes[index..]
                        .iter()
                        .take_while(|a| a.serial == attached.serial)
                        .count();
                self.texture_writes(runtime, serial, &writes[index..end])?;
                index = end;
            } else {
                self.texture_written(runtime, attached)?;
                index += 1;
            }
        }
        Ok(())
    }

    fn texture_writes(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        writes: &[AttachedTexture],
    ) -> Result<(), Error> {
        let description = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
        let spans = if let Some(backing) = self
            .textures
            .get(&serial)
            .and_then(|t| t.resident.as_ref())
            .map(|r| r.backing)
        {
            vec![backing]
        } else {
            runtime.gpu_spans(
                description.storage,
                layout::layout(&description.desc)
                    .map_err(texture_error)?
                    .size,
            )?
        };
        runtime.record_image_producer(&spans, self.producer_fact(runtime), writes)?;
        if let Some(texture) = self.textures.get_mut(&serial) {
            texture.source = None;
        }
        if let Some(resident) = self
            .textures
            .get_mut(&serial)
            .and_then(|t| t.resident.as_mut())
        {
            runtime.track_resident_texture(serial, Some(resident.backing))?;
            resident._dirty_lease = runtime.texture_owners.lease([serial]);
            resident.unsnapshotted = true;
            for &attached in writes {
                if !resident.dirty.contains(&attached) {
                    resident.dirty.push(attached);
                }
                if !resident.pending_writes.contains(&attached) {
                    resident.pending_writes.push(attached);
                }
            }
            // Recorded image ownership is not submission or canonical mutation.
            // Aliases materialize it before reading bytes; CPU write/version
            // history advances only when that readback actually commits.
            return Ok(());
        }
        // A non-resident 3D target (fog / volume) otherwise canonicalizes inside
        // the draw: texture_writebacks host-waits, and the tiled copy reads the
        // whole mip. Slice-by-slice setup then fences the device once per slice.
        // Keep those writes on the GPU and copy the volume once at submission.
        if runtime.replay_recording
            && runtime
                .textures
                .get(&serial)
                .is_some_and(|texture| texture.desc.target == 2)
        {
            self.note_deferred_volume_write(serial, writes);
            return Ok(());
        }
        self.texture_writebacks(runtime, serial, writes)
    }

    fn note_deferred_volume_write(&mut self, serial: u64, writes: &[AttachedTexture]) {
        static REPORTED: std::sync::Once = std::sync::Once::new();
        REPORTED.call_once(|| {
            eprintln!(
                "nvn: 3D image writes stay GPU-owned until prefix submission; one canonical volume copy, no per-slice host fence"
            );
        });
        let pending = self.deferred_volume_writes.entry(serial).or_default();
        for &attached in writes {
            if !pending.contains(&attached) {
                pending.push(attached);
            }
        }
    }

    pub(in crate::native) fn queue_deferred_volume_writes(
        &mut self,
        runtime: &Runtime,
    ) -> Result<(), Error> {
        if self.deferred_volume_writes.is_empty() {
            return Ok(());
        }
        let pending = std::mem::take(&mut self.deferred_volume_writes);
        let mut failed = Vec::new();
        let mut rest = pending.into_iter();
        let mut error = None;
        while let Some((serial, writes)) = rest.next() {
            match self.queue_texture_writeback(runtime, serial, &writes) {
                Ok(task) => self.recorded_image_writebacks.push(task),
                Err(found) => {
                    failed.push((serial, writes));
                    failed.extend(rest);
                    error = Some(found);
                    break;
                }
            }
        }
        if let Some(error) = error {
            self.deferred_volume_writes.extend(failed);
            return Err(error);
        }
        Ok(())
    }

    pub(in crate::native::replay::textures) fn texture_writebacks(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        writes: &[AttachedTexture],
    ) -> Result<(), Error> {
        let mut timing = crate::native::replay::phase_profile::Span::begin(
            "image-consumer",
            "prior-writer-completion",
        );
        let texture = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
        let size = layout::layout(&texture.desc).map_err(texture_error)?.size;
        timing.resource(serial, size);
        if !runtime.replay_recording && !runtime.canonical_completion {
            runtime.wait_previous_writers(&runtime.gpu_spans(texture.storage, size)?)?;
        }
        timing.advance("record-snapshot");
        let task = self.queue_texture_writeback(runtime, serial, writes)?;
        timing.advance("submit-snapshot");
        self.finish_replay_recording(runtime)?;
        let task = task.bind(self.gpu.submitted_batch().ok_or(Error::Argument)?)?;
        timing.advance("physical-completion");
        let completed = self
            .gpu
            .wait_submitted(task.submitted())
            .map_err(Error::Renderer)?;
        self.validate_storage_faults(runtime, &completed)?;
        timing.advance("canonical-publication");
        task.apply_audited(runtime, &completed, Some(&mut self.audit))
    }

    pub(in crate::native::replay::textures) fn queue_texture_writeback(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        writes: &[AttachedTexture],
    ) -> Result<RecordedImageWriteback, Error> {
        let mut timing =
            crate::native::replay::phase_profile::Span::begin("image-snapshot", "layout");
        let texture = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
        let info = layout::format_info(texture.desc.format).map_err(texture_error)?;
        let description = texture.desc;
        let raw_format = if (0x79..=0x94).contains(&description.format) {
            if description.format >= 0x87 {
                v::Format::R8G8B8A8_SRGB
            } else {
                v::Format::R8G8B8A8_UNORM
            }
        } else {
            info.format
        };
        let allocation = layout::layout(&description).map_err(texture_error)?;
        timing.resource(serial, allocation.size);
        timing.advance("write-coverage");
        let specs = write_specs(description, writes)?;
        let coverage = self.coverage_for_subresources(serial, description, &specs)?;
        let written_ranges = self.owned_texture_coverage(serial, coverage);
        let subresources: std::collections::BTreeSet<_> = specs.keys().copied().collect();
        timing.advance("record-gpu-copy");
        let gpu = self.textures.get(&serial).ok_or(Error::Object(serial))?;
        let gpu_id = gpu.id;
        let shadow = gpu.shadow.clone();
        let progress = gpu.progress.clone();
        let aspects = if info.depth && info.stencil {
            vec![v::ImageAspectFlags::DEPTH, v::ImageAspectFlags::STENCIL]
        } else if info.depth {
            vec![v::ImageAspectFlags::DEPTH]
        } else if info.stencil {
            vec![v::ImageAspectFlags::STENCIL]
        } else {
            vec![v::ImageAspectFlags::COLOR]
        };
        let requests: Vec<_> = subresources
            .iter()
            .flat_map(|&(layer, level)| {
                aspects.iter().map(move |&aspect| g::TextureReadback {
                    image: gpu.id,
                    level,
                    layer,
                    aspect,
                })
            })
            .collect();
        let world = self.audit.world_readback(serial, gpu_id)?;
        let native_tiled = world.is_none() && !self.audit.enabled()
            && !info.depth && !info.stencil && !info.expand_rgb
            && info.conversion == layout::Conversion::None
            && !(0x79..=0x94).contains(&description.format)
            // Vulkan's guaranteed storage range, not a device-specific guess.
            && allocation.size <= 128 * 1024 * 1024;
        let ticket = if native_tiled {
            RecordedTicket::Tiled(self.record_tiled_image(
                serial,
                description,
                allocation.size,
                &subresources,
            )?)
        } else {
            static REPORTED: std::sync::Once = std::sync::Once::new();
            REPORTED.call_once(|| eprintln!("nvn: image canonical CPU retile fallback: converted/depth/ASTC, oversized storage, or image auditing"));
            RecordedTicket::Linear(
                self.gpu
                    .record_texture_readbacks(&requests)
                    .map_err(Error::Renderer)?,
            )
        };
        timing.advance("canonical-generation");
        let generation = progress.next(written_ranges.clone())?;
        Ok(Writeback {
            _texture_lease: runtime.texture_owners.lease([serial]),
            ticket,
            shadow,
            progress,
            generation,
            written_ranges,
            description,
            info,
            raw_format,
            subresources,
            storage: texture.storage,
            serial,
            gpu: gpu_id,
            retained_bytes: allocation.size.saturating_mul(2),
            world,
        })
    }
    pub(in crate::native::replay::textures) fn texture_write_coverage(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        writes: &[AttachedTexture],
    ) -> Result<std::sync::Arc<[std::ops::Range<usize>]>, Error> {
        let description = runtime
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?
            .desc;
        let specs = write_specs(description, writes)?;
        let coverage = self.coverage_for_subresources(serial, description, &specs)?;
        Ok(self.owned_texture_coverage(serial, coverage))
    }

    fn coverage_for_subresources(
        &mut self,
        serial: u64,
        description: layout::TexDesc,
        subresources: &std::collections::BTreeMap<(u32, u32), Vec<std::ops::Range<u32>>>,
    ) -> Result<std::sync::Arc<[std::ops::Range<usize>]>, Error> {
        let mut all = Vec::new();
        for (&(layer, level), slices) in subresources {
            for slice in slices {
                all.extend(
                    self.texture_coverage(serial, description, layer, level, slice.clone())?
                        .iter()
                        .cloned(),
                );
            }
        }
        all.sort_unstable_by_key(|r| r.start);
        let mut merged: Vec<std::ops::Range<usize>> = Vec::new();
        for range in all {
            if let Some(last) = merged.last_mut().filter(|last| range.start <= last.end) {
                last.end = last.end.max(range.end);
            } else {
                merged.push(range);
            }
        }
        Ok(merged.into())
    }
}

fn write_specs(
    description: layout::TexDesc,
    writes: &[AttachedTexture],
) -> Result<std::collections::BTreeMap<(u32, u32), Vec<std::ops::Range<u32>>>, Error> {
    let allocation = layout::layout(&description).map_err(texture_error)?;
    let mut subresources: std::collections::BTreeMap<(u32, u32), Vec<std::ops::Range<u32>>> =
        std::collections::BTreeMap::new();
    for attached in writes {
        let first_level = attached
            .view
            .filter(|view| view.set_levels)
            .map_or(0, |view| u32::from(view.base_level));
        let levels = attached
            .view
            .filter(|view| view.set_levels)
            .map_or(1, |view| u32::from(view.levels));
        let first_layer = attached
            .view
            .filter(|view| view.set_layers)
            .map_or(0, |view| u32::from(view.min_layer));
        let layers = attached
            .view
            .filter(|view| view.set_layers)
            .map_or(allocation.layers, |view| u32::from(view.layers));
        if levels == 0
            || layers == 0
            || first_level
                .checked_add(levels)
                .is_none_or(|end| end > description.level_count())
        {
            return Err(Error::Argument);
        }
        if description.target == 2 {
            // Slice attachments write the 3D mip, not array layer Z.
            // Copy the complete GPU mip so other slices survive retile.
            for level in first_level..first_level + levels {
                let depth = description.depth.checked_shr(level).unwrap_or(0).max(1);
                let layers = attached.view.filter(|v| v.set_layers).map_or_else(
                    || depth.checked_sub(first_layer).ok_or(Error::Argument),
                    |v| Ok(u32::from(v.layers)),
                )?;
                if layers == 0
                    || first_layer
                        .checked_add(layers)
                        .is_none_or(|end| end > depth)
                {
                    return Err(Error::Argument);
                }
                subresources
                    .entry((0, level))
                    .or_default()
                    .push(first_layer..first_layer + layers);
            }
            continue;
        }
        if first_layer
            .checked_add(layers)
            .is_none_or(|end| end > allocation.layers)
        {
            return Err(Error::Argument);
        }
        for layer in first_layer..first_layer + layers {
            for level in first_level..first_level + levels {
                subresources.entry((layer, level)).or_default().push(0..1);
            }
        }
    }
    Ok(subresources)
}
