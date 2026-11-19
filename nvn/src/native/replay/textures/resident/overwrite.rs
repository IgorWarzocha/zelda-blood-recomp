//! A full clear is an ordered writer, not a consumer of historical image data.
//! Plan before recording; transfer exact canonical ownership only after the
//! real native clear has been recorded successfully.
use super::*;
use crate::native::DeviceSession;
mod buffer;
use buffer::BufferOverwrite;
mod commit;
mod decision;
use decision::ClearFallback;
pub(in crate::native::replay) use decision::{ClearPreparation, observe_command_clear};

struct PriorOwner {
    serial: u64,
    overwritten: Option<Vec<std::ops::Range<usize>>>,
    retire_native: bool,
}

pub(in crate::native::replay) struct ClearOverwrite {
    serial: u64,
    storage: u64,
    backing: Span,
    coverage: std::sync::Arc<[std::ops::Range<usize>]>,
    baseline: std::sync::Arc<Vec<u8>>,
    stamp: Option<::memory::CpuWriteStamp>,
    owners: Vec<PriorOwner>,
    buffer: Option<BufferOverwrite>,
    discarded_dirty_texels: u64,
}

impl ClearOverwrite {
    pub(in crate::native::replay) fn command_impact(&self) -> (u64, usize) {
        (self.discarded_dirty_texels, self.owners.len())
    }
    /// This is still preparation: no prior GPU owner has been cut yet.
    pub(in crate::native::replay) fn validate(
        &mut self,
        runtime: &DeviceSession,
    ) -> Result<(), Error> {
        if let Some(stamp) = &self.stamp {
            if runtime
                .shared
                .memory
                .lock()
                .map_err(|_| Error::Argument)?
                .cpu_write_unchanged(stamp)
                .map_err(|_| Error::Argument)?
            {
                return Ok(());
            }
            let address = self.backing.cpu_address.ok_or(Error::Argument)?;
            if self.buffer.is_some() {
                // This stamp carries original buffer authority. Equal bytes
                // cannot refresh it after a native/host/ABA store.
                return Err(Error::ConcurrentWrite {
                    address,
                    size: self.baseline.len(),
                }
                .context("full clear original buffer ownership changed"));
            }
            let next = runtime
                .shared
                .memory
                .lock()
                .map_err(|_| Error::Argument)?
                .cpu_write_stamp(::memory::GuestAddr::new(address), self.backing.size)
                .map_err(|_| Error::Argument)?
                .ok_or(Error::Argument)?;
            let current = runtime.gpu_read(self.storage, self.baseline.len())?;
            if self
                .coverage
                .iter()
                .any(|r| current[r.clone()] != self.baseline[r.clone()])
                || !runtime
                    .shared
                    .memory
                    .lock()
                    .map_err(|_| Error::Argument)?
                    .cpu_write_unchanged(&next)
                    .map_err(|_| Error::Argument)?
            {
                return Err(Error::ConcurrentWrite {
                    address,
                    size: self.baseline.len(),
                });
            }
            // Equal or independent padding/neighbour stores do not conflict
            // with this clear's exact texels. Never acknowledge a racing read.
            self.stamp = Some(next);
        }
        Ok(())
    }
}

impl Executor {
    pub(in crate::native::replay::textures) fn texture_texels_overlap(
        &mut self,
        runtime: &DeviceSession,
        a: u64,
        a_span: Span,
        b: u64,
        b_span: Span,
    ) -> Result<bool, Error> {
        let mut coverage = Vec::new();
        for serial in [a, b] {
            let texture = runtime
                .shared
                .textures
                .get(&serial)
                .ok_or(Error::Object(serial))?;
            let d = texture.desc;
            let geometry = texture.layout;
            if !matches!(d.target, 1 | 7) || d.level_count() != 1 || geometry.layers != 1 {
                return Ok(true);
            }
            coverage.push(self.texture_coverage(serial, d, 0, 0, 0..1)?);
        }
        let projected = project(&coverage[0], a_span, b_span)?;
        Ok(intersects(&projected, &coverage[1]))
    }

    pub(in crate::native::replay::textures) fn cut_owner_needed(
        &mut self,
        runtime: &DeviceSession,
        owner: u64,
        serial: u64,
        spans: &[Span],
    ) -> Result<bool, Error> {
        let [requested] = spans else { return Ok(true) };
        let definition = runtime
            .shared
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        let d = definition.desc;
        let geometry = definition.layout;
        let texture = &self.memory.images[&owner];
        let resident = texture.resident.as_ref().ok_or(Error::Argument)?;
        let backing = resident.backing;
        let dirty = if resident.unsnapshotted {
            resident.pending_writes.clone()
        } else if texture.progress.pending() {
            resident.dirty.clone()
        } else {
            Vec::new()
        };
        let live = self.texture_write_coverage(runtime, owner, &dirty)?;
        let live = self.owned_texture_coverage(owner, live);
        if live.is_empty() {
            return Ok(false);
        }
        let requested_texels = self.full_texture_coverage(serial, d, geometry)?;
        let requested = project(&requested_texels, *requested, backing)?;
        // Allocation overlap alone is not a dependency: none of this image's
        // texels reads the historical owner's remaining dirty bytes. Keep the
        // native owners independent instead of downloading either through RAM.
        Ok(intersects(&live, &requested))
    }

    pub(in crate::native::replay) fn prepare_clear_overwrite(
        &mut self,
        runtime: &DeviceSession,
        attached: AttachedTexture,
        aspects: v::ImageAspectFlags,
    ) -> Result<ClearPreparation, Error> {
        let serial = attached.serial.value();
        if self.audit.enabled()
            || self
                .audit
                .world_readback(serial, self.memory.images.get(&serial).map_or(0, |t| t.id))?
                .is_some()
        {
            // Explicit image auditing needs the old production readbacks too.
            static AUDIT: std::sync::Once = std::sync::Once::new();
            AUDIT.call_once(|| eprintln!("nvn: full-clear canonical consumer fallback while explicit GPU image auditing is active"));
            return Ok(ClearPreparation::Fallback(ClearFallback::Audit));
        }
        let texture = runtime
            .shared
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        let d = texture.desc;
        let info = layout::format_info(d.format).map_err(texture_error)?;
        let all_aspects = if info.depth || info.stencil {
            (if info.depth {
                v::ImageAspectFlags::DEPTH
            } else {
                v::ImageAspectFlags::empty()
            }) | (if info.stencil {
                v::ImageAspectFlags::STENCIL
            } else {
                v::ImageAspectFlags::empty()
            })
        } else {
            v::ImageAspectFlags::COLOR
        };
        let geometry = texture.layout;
        let view = attached.view.ok_or(Error::Argument)?;
        if !runtime.phase.recording()
            || !matches!(d.target, 1 | 7)
            || d.samples > 1
            || d.level_count() != 1
            || geometry.layers != 1
            || view.base_level != 0
            || view.min_layer != 0
            || aspects != all_aspects
            || info.block.width != 1
            || info.block.height != 1
        {
            static SHAPE: std::sync::Once = std::sync::Once::new();
            SHAPE.call_once(|| eprintln!("nvn: full-clear ownership capability fallback: target={} levels={} layers={} aspects={aspects:?}/{all_aspects:?}; ordinary canonical consumer retained for partial/complex clears", d.target, d.level_count(), geometry.layers));
            return Ok(ClearPreparation::Fallback(ClearFallback::Shape));
        }
        let spans = texture.spans(runtime, geometry.size)?;
        for &span in spans.iter() {
            runtime.arm_native_gpu_span(span)?;
        }
        runtime
            .counter_span_dependency(&spans)
            .map_err(|error| self.clear_dependency_error("counter-producer", serial, error))?;
        let [backing] = &spans[..] else {
            return Ok(ClearPreparation::Fallback(ClearFallback::SplitBacking));
        };
        let backing = *backing;
        if self
            .memory
            .images
            .get(&serial)
            .is_some_and(|t| t.progress.pending())
        {
            let epoch = runtime.active_replay_epoch()?;
            self.observe_clear_dependency("target-image-publication", Some(serial), epoch, None);
            return Err(Error::blocked_on_replay(epoch));
        }
        let selected = self.texture_coverage(serial, d, 0, 0, 0..1)?;
        let mut discarded_dirty_texels = 0u64;
        if let Some(resident) = self
            .memory
            .images
            .get(&serial)
            .and_then(|t| t.resident.as_ref())
            .filter(|r| r.unsnapshotted)
        {
            let writes = resident.pending_writes.clone();
            let overwritten = resident.overwritten.clone();
            let live = self.texture_write_coverage(runtime, serial, &writes)?;
            discarded_dirty_texels += super::super::coverage::subtract_ranges(&live, &overwritten)
                .iter()
                .map(|r| (r.end - r.start) as u64)
                .sum::<u64>();
        }
        let candidates: Vec<_> = self
            .memory
            .backings
            .iter()
            .copied()
            .filter(|&owner| {
                owner != serial
                    && span_overlaps(
                        &self.memory.images[&owner]
                            .resident
                            .as_ref()
                            .unwrap()
                            .backing,
                        &backing,
                    )
            })
            .collect();
        let mut owners = Vec::new();
        for owner in candidates {
            if self.memory.images[&owner].progress.pending() {
                let epoch = runtime.active_replay_epoch()?;
                self.observe_clear_dependency("alias-image-publication", Some(owner), epoch, None);
                return Err(Error::blocked_on_replay(epoch));
            }
            if self.operation_textures.contains(&owner) {
                // Never reassign an image already prepared by this operation.
                // Its ordinary alias/consumer checks retain that boundary.
                return Ok(ClearPreparation::Fallback(ClearFallback::PreparedAlias));
            }
            let r = self.memory.images[&owner].resident.as_ref().unwrap();
            let cuts = project(&selected, backing, r.backing)?;
            if cuts.is_empty() {
                continue;
            }
            if self
                .audit
                .world_readback(owner, self.memory.images[&owner].id)?
                .is_some()
            {
                // The diagnostic pair survives the generic audit record budget.
                // Keep its genuine historical alias consumer so the immutable
                // readback sink can observe it before this clear replaces it.
                return Ok(ClearPreparation::Fallback(ClearFallback::AuditedAlias));
            }
            // Earlier completed subresources already have canonical bytes;
            // retain only currently unsnapshotted GPU results, not historical
            // resident dirtiness that happened to remain in the view list.
            let dirty = r.pending_writes.clone();
            let unsnapshotted = r.unsnapshotted;
            let mut overwritten = r.overwritten.clone();
            let previous_cuts = overwritten.clone();
            overwritten.extend(cuts);
            overwritten = merge(overwritten);
            if overwritten.len() > 65536 {
                static FRAGMENTED: std::sync::Once = std::sync::Once::new();
                FRAGMENTED.call_once(|| eprintln!("nvn: full-clear ownership fragmentation fallback at 65536 exact ranges; canonical consumer retained, no widened overwrite mask"));
                return Ok(ClearPreparation::Fallback(ClearFallback::Fragmented));
            }
            let live = self.texture_write_coverage(runtime, owner, &dirty)?;
            let remaining = super::super::coverage::subtract_ranges(&live, &overwritten);
            if unsnapshotted {
                let before = super::super::coverage::subtract_ranges(&live, &previous_cuts);
                discarded_dirty_texels +=
                    before.iter().map(|r| (r.end - r.start) as u64).sum::<u64>()
                        - remaining
                            .iter()
                            .map(|r| (r.end - r.start) as u64)
                            .sum::<u64>();
            }
            owners.push(PriorOwner {
                serial: owner,
                overwritten: (unsnapshotted && !remaining.is_empty()).then_some(overwritten),
                retire_native: !self.image_consumers.pinned(owner)
                    && !self.scene.protects(owner)
                    && !self.operation_textures.residency_pinned(owner),
            });
        }
        if let Some(producer) = runtime.previous_span_epoch(&spans)? {
            // Capture CPU conflict baselines only after earlier canonical
            // tickets have published. Sealing a prefix does not force the old
            // large resident image through RAM under the selected fence policy.
            let epoch = runtime.active_replay_epoch()?;
            self.observe_clear_dependency(
                "previous-canonical-writer",
                Some(serial),
                epoch,
                Some(producer),
            );
            return Err(Error::blocked_on_replay(epoch));
        }
        // Full clears consume no old texel output. A transferable buffer
        // owner may hand over its original conflict witness after exact E
        // comparison; every unsupported/pending owner keeps its CPU boundary.
        let buffer = self.prepare_clear_buffer_overwrite(runtime, backing, &selected)?;
        if buffer.is_none() {
            self.materialize_buffer_address(runtime, texture.storage, geometry.size)
                .map_err(|error| self.clear_dependency_error("buffer-consumer", serial, error))?;
        }
        // A clear consumes canonical bytes only as conflict evidence, not as
        // native image input. Share that immutable evidence across repeated
        // clears and aliases until a real canonical mutation invalidates it.
        let previous = match self.memory.images.get(&serial) {
            Some(texture) => texture
                .shadow
                .lock()
                .map_err(|_| Error::Argument)?
                .bytes
                .clone(),
            None => Default::default(),
        };
        let capture = self
            .capture_texture_baseline(runtime, texture.storage, geometry.size, previous)
            .map_err(|error| self.clear_dependency_error("conflict-baseline", serial, error))?;
        let stamp = capture.proof.as_ref().and_then(|proof| proof.stamp.clone());
        if backing.cpu_address.is_some() && stamp.is_none() {
            return Ok(ClearPreparation::Fallback(ClearFallback::CpuObservation));
        }
        if let Some(buffer) = &buffer
            && !buffer.matches_baseline(&capture.bytes)?
        {
            self.materialize_buffer_address(runtime, texture.storage, geometry.size)
                .map_err(|error| self.clear_dependency_error("buffer-witness", serial, error))?;
            return Ok(ClearPreparation::Fallback(ClearFallback::BufferWitness));
        }
        let baseline = capture.bytes;
        // Normal cache trimming during view allocation cannot retire or detach
        // an owner whose exact mask this transaction is about to transfer.
        for owner in &owners {
            self.protect_texture(owner.serial);
        }
        Ok(ClearPreparation::Ready(ClearOverwrite {
            serial,
            storage: texture.storage,
            backing,
            coverage: selected.ranges(),
            baseline,
            stamp,
            owners,
            buffer,
            discarded_dirty_texels,
        }))
    }
}

fn intersects(a: &[std::ops::Range<usize>], b: &[std::ops::Range<usize>]) -> bool {
    let (mut left, mut right) = (0, 0);
    while left < a.len() && right < b.len() {
        if a[left].start < b[right].end && b[right].start < a[left].end {
            return true;
        }
        if a[left].end <= b[right].start {
            left += 1;
        } else {
            right += 1;
        }
    }
    false
}

/// Project the new writer's exact texel intervals into a historical owner's
/// canonical coordinates, including imported CPU aliases with distinct serials.
pub(super) fn project(
    ranges: &[std::ops::Range<usize>],
    writer: Span,
    owner: Span,
) -> Result<Vec<std::ops::Range<usize>>, Error> {
    let (write_base, owner_base) = if writer.serial == owner.serial {
        (writer.offset, owner.offset)
    } else if let (Some(a), Some(b)) = (writer.cpu_address, owner.cpu_address) {
        (a, b)
    } else {
        return Err(Error::Argument);
    };
    let owner_end = owner_base.checked_add(owner.size).ok_or(Error::Argument)?;
    let mut out = Vec::new();
    for range in ranges {
        let start = write_base
            .checked_add(range.start as u64)
            .ok_or(Error::Argument)?
            .max(owner_base);
        let end = write_base
            .checked_add(range.end as u64)
            .ok_or(Error::Argument)?
            .min(owner_end);
        if start < end {
            out.push(
                usize::try_from(start - owner_base).map_err(|_| Error::Argument)?
                    ..usize::try_from(end - owner_base).map_err(|_| Error::Argument)?,
            );
        }
    }
    Ok(out)
}

pub(super) use super::super::coverage::merge;
