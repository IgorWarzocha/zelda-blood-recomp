//! Record image downloads and their exact mip/layer/slice coverage.
use super::*;
use crate::native::DeviceSession;
impl Executor {
    pub(in crate::native::replay) fn texture_written(
        &mut self,
        runtime: &DeviceSession,
        attached: AttachedTexture,
    ) -> Result<(), Error> {
        let serial = attached.serial.value();
        self.texture_writes(runtime, serial, std::slice::from_ref(&attached))
    }

    pub(in crate::native::replay) fn textures_written(
        &mut self,
        runtime: &DeviceSession,
        writes: &[AttachedTexture],
    ) -> Result<(), Error> {
        let mut index = 0;
        while index < writes.len() {
            let attached = writes[index];
            let serial = attached.serial.value();
            if runtime
                .shared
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
        runtime: &DeviceSession,
        serial: u64,
        writes: &[AttachedTexture],
    ) -> Result<(), Error> {
        // This hook runs after the guest operation was recorded. A later
        // materialize in the same command must not replay that operation.
        self.guest_operation_recorded = true;
        let description = runtime
            .shared
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        let spans = if let Some(backing) = self
            .memory
            .images
            .get(&serial)
            .and_then(|t| t.resident.as_ref())
            .map(|r| r.backing)
        {
            std::sync::Arc::<[_]>::from([backing])
        } else {
            description.spans(runtime, description.layout.size)?
        };
        runtime.record_image_producer(&spans, self.producer_fact(runtime), writes)?;
        let owner = self.operation_textures.owner(serial);
        let owned_writes;
        let (serial, writes) = if owner != serial {
            owned_writes = writes
                .iter()
                .map(|write| {
                    let mut write = *write;
                    write.serial = crate::record::TextureSerial::new(owner);
                    write
                })
                .collect::<Vec<_>>();
            (owner, owned_writes.as_slice())
        } else {
            (serial, writes)
        };
        self.promote_volume_owner(runtime, serial)?;
        if let Some(texture) = self.memory.images.get_mut(&serial) {
            texture.next_image_generation()?;
            texture.source = None;
        }
        if let Some(resident) = self
            .memory
            .images
            .get_mut(&serial)
            .and_then(|t| t.resident.as_mut())
        {
            runtime.track_resident_texture(serial, Some(resident.backing))?;
            resident._dirty_lease = runtime.shared.texture_owners.lease([serial]);
            resident.unsnapshotted = true;
            resident.require_prefix_snapshot();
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
        if self.replay_command(runtime) && !runtime.phase.canonical() {
            // The download joins this job's completion prefix. Block the queue
            // after the command commits; do not wait on the recording CPU and
            // do not replay the operation.
            let task = self.queue_texture_writeback(runtime, serial, writes)?;
            self.open.publications.image(task)?;
            self.canonical_pause = Some(runtime.active_replay_epoch()?);
            note_deferred_writeback();
            return Ok(());
        }
        self.texture_writebacks(runtime, serial, writes)
    }

    pub(in crate::native::replay::textures) fn texture_writebacks(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        writes: &[AttachedTexture],
    ) -> Result<(), Error> {
        let mut timing = crate::native::replay::phase_profile::Span::begin(
            "image-consumer",
            "prior-writer-completion",
        );
        let texture = runtime
            .shared
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        let size = texture.layout.size;
        timing.resource(serial, size);
        if !runtime.phase.recording() && !runtime.phase.canonical() {
            runtime.wait_previous_writers(&texture.spans(runtime, size)?)?;
        }
        timing.advance("record-snapshot");
        let task = self.queue_texture_writeback(runtime, serial, writes)?;
        if runtime.phase.deferred() {
            self.retain_visibility_texture(runtime, serial, task.generation())?;
        }
        self.open.publications.image(task)?;
        if runtime.phase.deferred() {
            return Ok(());
        }
        timing.advance("ordered-canonical-consumer");
        self.complete_recorded_prefix(runtime)
    }

    pub(in crate::native::replay::textures) fn queue_texture_writeback(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        writes: &[AttachedTexture],
    ) -> Result<RecordedImageWriteback, Error> {
        let mut timing =
            crate::native::replay::phase_profile::Span::begin("image-snapshot", "layout");
        let texture = runtime
            .shared
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?;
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
        let allocation = texture.layout;
        let backing = texture.spans(runtime, allocation.size)?.into();
        timing.resource(serial, allocation.size);
        timing.advance("write-coverage");
        let specs = write_specs(&texture, writes)?;
        let coverage = self.coverage_for_subresources(serial, description, &specs)?;
        let written_ranges = self.owned_texture_coverage(serial, coverage);
        let subresources: std::collections::BTreeSet<_> = specs.keys().copied().collect();
        timing.advance("record-gpu-copy");
        let gpu = self
            .memory
            .images
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        let gpu_id = gpu.id;
        let image_generation = gpu.image_generation;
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
            && raw_tiled_aspect(description, info).is_some()
            // Vulkan's guaranteed storage range, not a device-specific guess.
            && allocation.size <= 128 * 1024 * 1024;
        let mut sample_planes = Vec::new();
        let ticket = if description.samples > 1 {
            if world.is_some() {
                return Err(Error::Unsupported(
                    "world pixel audit requires explicit multisample plane selection".into(),
                ));
            }
            let (ticket, planes) =
                self.record_multisample_image(gpu_id, description, info, &subresources)?;
            sample_planes = planes;
            RecordedTicket::Samples(ticket)
        } else if native_tiled {
            RecordedTicket::Tiled(self.record_tiled_image(
                serial,
                description,
                allocation,
                &subresources,
            )?)
        } else {
            static REPORTED: std::sync::Once = std::sync::Once::new();
            REPORTED.call_once(|| eprintln!("nvn: image canonical CPU retile fallback: converted/combined-depth-stencil/ASTC, oversized storage, or image auditing"));
            RecordedTicket::Linear(
                self.gpu
                    .record_texture_readbacks(&requests)
                    .map_err(Error::Renderer)?,
            )
        };
        timing.advance("canonical-generation");
        let epoch = if runtime.phase.recording() || runtime.phase.deferred() {
            Some(runtime.active_replay_epoch()?)
        } else {
            None
        };
        let generation = progress.next(written_ranges.clone(), image_generation, epoch)?;
        Ok(Writeback {
            _texture_lease: runtime.shared.texture_owners.lease([serial]),
            ticket,
            shadow,
            progress,
            generation,
            image_generation,
            written_ranges,
            info,
            raw_format,
            subresources,
            retained_bytes: allocation.size.saturating_mul(2).max(
                sample_planes
                    .iter()
                    .map(|(_, _, plane)| plane.total_bytes.saturating_mul(2))
                    .sum::<u64>()
                    .saturating_add(allocation.size),
            ),
            sample_planes,
            storage: texture.storage,
            backing,
            serial,
            gpu: gpu_id,
            world,
            definition: texture,
        })
    }
    pub(in crate::native::replay::textures) fn texture_write_coverage(
        &mut self,
        runtime: &DeviceSession,
        serial: u64,
        writes: &[AttachedTexture],
    ) -> Result<std::sync::Arc<[std::ops::Range<usize>]>, Error> {
        let texture = runtime
            .shared
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        let specs = write_specs(&texture, writes)?;
        let coverage = self.coverage_for_subresources(serial, texture.desc, &specs)?;
        Ok(self.owned_texture_coverage(serial, coverage))
    }
}

pub(in crate::native::replay::textures) fn write_specs(
    texture: &crate::native::texture::Texture,
    writes: &[AttachedTexture],
) -> Result<super::super::coverage::Selection, Error> {
    let description = texture.desc;
    let allocation = texture.layout;
    let mut subresources = super::super::coverage::Selection::new();
    use crate::native::texture_view::subresource_range;
    for attached in writes {
        let first_level = attached
            .view
            .filter(|view| view.set_levels)
            .map_or(0, |view| u32::from(view.base_level));
        let levels = subresource_range(
            first_level,
            attached
                .view
                .filter(|view| view.set_levels)
                .map_or(1, |view| u32::from(view.levels)),
            description.level_count(),
        )?;
        let first_layer = attached
            .view
            .filter(|view| view.set_layers)
            .map_or(0, |view| u32::from(view.min_layer));
        let layer_count = attached
            .view
            .filter(|view| view.set_layers)
            .map_or(0, |view| u32::from(view.layers));
        for level in levels {
            if description.target == 2 {
                // Slice attachments write the 3D mip, not array layer Z.
                // Copy the complete GPU mip so other slices survive retile.
                let depth = description.depth.checked_shr(level).unwrap_or(0).max(1);
                let slices = subresource_range(first_layer, layer_count, depth)?;
                subresources.entry((0, level)).or_default().push(slices);
            } else {
                for layer in subresource_range(first_layer, layer_count, allocation.layers)? {
                    subresources.entry((layer, level)).or_default().push(0..1);
                }
            }
        }
    }
    Ok(subresources)
}

fn note_deferred_writeback() {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static PAUSED: AtomicU64 = AtomicU64::new(0);
    let count = PAUSED.fetch_add(1, Relaxed) + 1;
    if count.is_power_of_two() {
        eprintln!(
            "nvn: post-operation image snapshots paused={count}; queue blocks after the command commits, completion worker publishes, recording CPU does not wait"
        );
    }
}
