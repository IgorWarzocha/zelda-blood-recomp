use super::*;
impl Executor {
    pub(in super::super) fn texture_written(
        &mut self,
        runtime: &Runtime,
        attached: AttachedTexture,
    ) -> Result<(), Error> {
        let serial = attached.serial.value();
        self.texture_writes(runtime, serial, std::slice::from_ref(&attached))
    }

    pub(in super::super) fn textures_written(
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
        self.texture_writebacks(runtime, serial, writes)
    }

    pub(super) fn texture_writebacks(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        writes: &[AttachedTexture],
    ) -> Result<(), Error> {
        let texture = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
        let size = layout::layout(&texture.desc).map_err(texture_error)?.size;
        if !runtime.replay_recording && !runtime.canonical_completion {
            runtime.wait_previous_writers(&runtime.gpu_spans(texture.storage, size)?)?;
        }
        let task = self.queue_texture_writeback(runtime, serial, writes)?;
        self.gpu.flush_recorded().map_err(Error::Renderer)?;
        let task = task.bind(self.gpu.submitted_batch().ok_or(Error::Argument)?)?;
        let completed = self
            .gpu
            .wait_submitted(task.submitted())
            .map_err(Error::Renderer)?;
        task.apply_audited(runtime, &completed, Some(&mut self.audit))
    }

    pub(super) fn queue_texture_writeback(
        &mut self,
        runtime: &Runtime,
        serial: u64,
        writes: &[AttachedTexture],
    ) -> Result<RecordedImageWriteback, Error> {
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
        let specs = write_specs(description, writes)?;
        let written_ranges = self.coverage_for_subresources(serial, description, &specs)?;
        let subresources: std::collections::BTreeSet<_> = specs.keys().copied().collect();
        let gpu = self.textures.get(&serial).ok_or(Error::Object(serial))?;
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
        let ticket = self
            .gpu
            .record_texture_readbacks(&requests)
            .map_err(Error::Renderer)?;
        let shadow = gpu.shadow.clone();
        let progress = gpu.progress.clone();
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
            gpu: gpu.id,
            retained_bytes: allocation.size.saturating_mul(2),
        })
    }
    pub(super) fn texture_write_coverage(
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
        self.coverage_for_subresources(serial, description, &specs)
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
                let key = (layer, level, slice.start, slice.end);
                if !self.textures[&serial].coverage.contains_key(&key) {
                    let ranges: std::sync::Arc<[std::ops::Range<usize>]> =
                        layout::retile_ranges(&description, level, layer, slice.clone())
                            .map_err(texture_error)?
                            .into();
                    self.textures
                        .get_mut(&serial)
                        .unwrap()
                        .coverage
                        .insert(key, ranges);
                }
                all.extend(self.textures[&serial].coverage[&key].iter().cloned());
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

#[derive(Default)]
pub(super) struct Canonical {
    // GPU-image baseline: independent CPU bytes are preserved in memory, not
    // absorbed here before a real source upload can refresh their GPU image.
    pub bytes: Vec<u8>,
}

#[derive(Default)]
pub(super) struct CanonicalProgress {
    queued: std::sync::atomic::AtomicU64,
    committed: std::sync::atomic::AtomicU64,
    coverage:
        std::sync::Mutex<std::collections::BTreeMap<u64, std::sync::Arc<[std::ops::Range<usize>]>>>,
}
impl CanonicalProgress {
    pub(super) fn pending(&self) -> bool {
        use std::sync::atomic::Ordering::Acquire;
        self.queued.load(Acquire) != self.committed.load(Acquire)
    }
    fn next(&self, ranges: std::sync::Arc<[std::ops::Range<usize>]>) -> Result<u64, Error> {
        use std::sync::atomic::Ordering::{AcqRel, Acquire};
        let mut coverage = self.coverage.lock().map_err(|_| Error::Argument)?;
        let generation = self
            .queued
            .fetch_update(AcqRel, Acquire, |n| n.checked_add(1))
            .map(|n| n + 1)
            .map_err(|_| Error::Argument)?;
        coverage.insert(generation, ranges);
        Ok(generation)
    }
    pub(super) fn conflicts(&self, expected: &[u8], current: &[u8]) -> Result<bool, Error> {
        if expected.len() != current.len() {
            return Err(Error::Argument);
        }
        let coverage = self.coverage.lock().map_err(|_| Error::Argument)?;
        Ok(coverage.values().any(|ranges| {
            ranges
                .iter()
                .any(|r| expected[r.clone()] != current[r.clone()])
        }))
    }
    fn finish(&self, generation: u64) -> Result<(), Error> {
        let mut coverage = self.coverage.lock().map_err(|_| Error::Argument)?;
        if coverage.remove(&generation).is_none() {
            return Err(Error::Argument);
        }
        self.committed
            .store(generation, std::sync::atomic::Ordering::Release);
        Ok(())
    }

    fn validate(&self, generation: u64) -> Result<(), Error> {
        if self
            .committed
            .load(std::sync::atomic::Ordering::Acquire)
            .checked_add(1)
            != Some(generation)
        {
            return Err(Error::Argument);
        }
        Ok(())
    }
}

pub(in crate::native) type ImageWriteback = Writeback<g::TextureReadbackTicket>;
pub(in crate::native) type RecordedImageWriteback = Writeback<g::RecordedTextureReadback>;
pub(in crate::native) struct Writeback<T> {
    _texture_lease: crate::texture_lifetime::Leases,
    ticket: T,
    shadow: std::sync::Arc<std::sync::Mutex<Canonical>>,
    progress: std::sync::Arc<CanonicalProgress>,
    generation: u64,
    written_ranges: std::sync::Arc<[std::ops::Range<usize>]>,
    description: layout::TexDesc,
    info: layout::FormatInfo,
    raw_format: v::Format,
    subresources: std::collections::BTreeSet<(u32, u32)>,
    storage: u64,
    serial: u64,
    gpu: u64,
    retained_bytes: u64,
}

impl RecordedImageWriteback {
    pub(in crate::native) fn retained_bytes(&self) -> u64 {
        self.retained_bytes
    }
    pub(in crate::native) fn bind(
        self,
        batch: vk::SubmittedBatch,
    ) -> Result<ImageWriteback, Error> {
        let ticket = batch.bind_readback(self.ticket).map_err(Error::Renderer)?;
        Ok(Writeback {
            ticket,
            _texture_lease: self._texture_lease,
            shadow: self.shadow,
            progress: self.progress,
            generation: self.generation,
            written_ranges: self.written_ranges,
            description: self.description,
            info: self.info,
            raw_format: self.raw_format,
            subresources: self.subresources,
            storage: self.storage,
            serial: self.serial,
            gpu: self.gpu,
            retained_bytes: self.retained_bytes,
        })
    }
}

impl ImageWriteback {
    pub(in crate::native) fn retained_bytes(&self) -> u64 {
        self.retained_bytes
    }
    pub(in crate::native) fn submitted(&self) -> vk::Submitted {
        self.ticket.submitted()
    }
    pub(in crate::native) fn apply(
        &self,
        runtime: &Runtime,
        completed: &vk::Completed,
    ) -> Result<(), Error> {
        self.apply_audited(runtime, completed, None)
    }
    fn apply_audited(
        &self,
        runtime: &Runtime,
        completed: &vk::Completed,
        mut audit: Option<&mut super::super::audit::Audit>,
    ) -> Result<(), Error> {
        let expected = {
            let state = self.shadow.lock().map_err(|_| Error::Argument)?;
            self.progress.validate(self.generation)?;
            state.bytes.clone()
        };
        let mut downloaded = self
            .ticket
            .read(completed)
            .map_err(Error::Renderer)?
            .into_iter();
        let mut storage = expected.clone();
        let description = self.description;
        let info = self.info;
        let started = audit.as_deref().and_then(|a| a.readback_start());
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
                super::super::texels::join_depth_stencil(info, &depth, &stencil)?
            } else {
                let raw = downloaded.next().ok_or(Error::Argument)?;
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
                super::super::texels::download(info, raw)?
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
        let mut state = self.shadow.lock().map_err(|_| Error::Argument)?;
        self.progress.validate(self.generation)?;
        if state.bytes != expected {
            return Err(Error::Argument);
        }
        runtime.gpu_write_ranges_if_unchanged(
            self.storage,
            &expected,
            &storage,
            &self.written_ranges,
        )?;
        state.bytes = storage;
        // Keep the GPU image baseline, not independent CPU bytes. Otherwise a
        // later pending GPU subresource write could absorb a genuine conflict.
        self.progress.finish(self.generation)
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
