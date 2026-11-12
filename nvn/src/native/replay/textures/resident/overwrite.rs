//! A full clear is an ordered writer, not a consumer of historical image data.
//! Plan before recording; transfer exact canonical ownership only after the
//! real native clear has been recorded successfully.
use super::*;
mod decision;
use decision::ClearFallback;
pub(in crate::native::replay) use decision::{ClearPreparation, observe_command_clear};

struct PriorOwner {
    serial: u64,
    overwritten: Option<Vec<std::ops::Range<usize>>>,
}

pub(in crate::native::replay) struct ClearOverwrite {
    serial: u64,
    storage: u64,
    backing: Span,
    coverage: std::sync::Arc<[std::ops::Range<usize>]>,
    baseline: Vec<u8>,
    stamp: Option<::memory::CpuWriteStamp>,
    owners: Vec<PriorOwner>,
    discarded_dirty_texels: u64,
}

impl ClearOverwrite {
    pub(in crate::native::replay) fn command_impact(&self) -> (u64, usize) {
        (self.discarded_dirty_texels, self.owners.len())
    }
    /// This is still preparation: no prior GPU owner has been cut yet.
    pub(in crate::native::replay) fn validate(&mut self, runtime: &Runtime) -> Result<(), Error> {
        if let Some(stamp) = &self.stamp {
            if runtime
                .memory
                .lock()
                .map_err(|_| Error::Argument)?
                .cpu_write_unchanged(stamp)
                .map_err(|_| Error::Argument)?
            {
                return Ok(());
            }
            let address = self.backing.cpu_address.ok_or(Error::Argument)?;
            let next = runtime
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
        runtime: &Runtime,
        a: u64,
        a_span: Span,
        b: u64,
        b_span: Span,
    ) -> Result<bool, Error> {
        let mut coverage = Vec::new();
        for serial in [a, b] {
            let d = runtime
                .textures
                .get(&serial)
                .ok_or(Error::Object(serial))?
                .desc;
            let geometry = layout::layout(&d).map_err(texture_error)?;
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
        runtime: &Runtime,
        owner: u64,
        serial: u64,
        spans: &[Span],
    ) -> Result<bool, Error> {
        let [requested] = spans else { return Ok(true) };
        let d = runtime
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?
            .desc;
        let geometry = layout::layout(&d).map_err(texture_error)?;
        if !matches!(d.target, 1 | 7) || d.level_count() != 1 || geometry.layers != 1 {
            return Ok(true);
        }
        let texture = &self.textures[&owner];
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
        let requested_texels = self.texture_coverage(serial, d, 0, 0, 0..1)?;
        let requested = project(&requested_texels, *requested, backing)?;
        // Allocation overlap alone is not a dependency: none of this image's
        // texels reads the historical owner's remaining dirty bytes. Keep the
        // native owners independent instead of downloading either through RAM.
        Ok(intersects(&live, &requested))
    }

    pub(in crate::native::replay) fn prepare_clear_overwrite(
        &mut self,
        runtime: &Runtime,
        attached: AttachedTexture,
        aspects: v::ImageAspectFlags,
    ) -> Result<ClearPreparation, Error> {
        let serial = attached.serial.value();
        if self.audit.enabled()
            || self
                .audit
                .world_readback(serial, self.textures.get(&serial).map_or(0, |t| t.id))?
                .is_some()
        {
            // Explicit image auditing needs the old production readbacks too.
            static AUDIT: std::sync::Once = std::sync::Once::new();
            AUDIT.call_once(|| eprintln!("nvn: full-clear canonical consumer fallback while explicit GPU image auditing is active"));
            return Ok(ClearPreparation::Fallback(ClearFallback::Audit));
        }
        let texture = runtime.textures.get(&serial).ok_or(Error::Object(serial))?;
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
        let geometry = layout::layout(&d).map_err(texture_error)?;
        let view = attached.view.ok_or(Error::Argument)?;
        if !runtime.replay_recording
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
        let spans = runtime.gpu_spans(texture.storage, geometry.size)?;
        for &span in &spans {
            runtime.arm_native_gpu_span(span)?;
        }
        runtime.counter_span_dependency(&spans)?;
        let [backing] = spans.as_slice() else {
            return Ok(ClearPreparation::Fallback(ClearFallback::SplitBacking));
        };
        let backing = *backing;
        if self
            .textures
            .get(&serial)
            .is_some_and(|t| t.progress.pending())
        {
            return Err(Error::ReplayDependency(runtime.active_replay_epoch()?));
        }
        let selected = self.texture_coverage(serial, d, 0, 0, 0..1)?;
        let mut discarded_dirty_texels = 0u64;
        if let Some(resident) = self
            .textures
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
            .texture_residents
            .iter()
            .copied()
            .filter(|&owner| {
                owner != serial
                    && span_overlaps(
                        &self.textures[&owner].resident.as_ref().unwrap().backing,
                        &backing,
                    )
            })
            .collect();
        let mut owners = Vec::new();
        for owner in candidates {
            if self.textures[&owner].progress.pending() {
                return Err(Error::ReplayDependency(runtime.active_replay_epoch()?));
            }
            if self.operation_textures.contains(&owner) {
                // Never reassign an image already prepared by this operation.
                // Its ordinary alias/consumer checks retain that boundary.
                return Ok(ClearPreparation::Fallback(ClearFallback::PreparedAlias));
            }
            let r = self.textures[&owner].resident.as_ref().unwrap();
            let cuts = project(&selected, backing, r.backing)?;
            if cuts.is_empty() {
                continue;
            }
            if self
                .audit
                .world_readback(owner, self.textures[&owner].id)?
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
            });
        }
        if runtime.previous_span_epoch(&spans)?.is_some() {
            // Capture CPU conflict baselines only after earlier canonical
            // tickets have published. Sealing a prefix does not force the old
            // large resident image through RAM under the selected fence policy.
            return Err(Error::ReplayDependency(runtime.active_replay_epoch()?));
        }
        // A buffer writer may also precede this clear. Its genuine canonical
        // consumer boundary still has to complete before capturing a baseline.
        self.materialize_buffer_address(runtime, texture.storage, geometry.size)?;
        let stamp = if let Some(address) = backing.cpu_address {
            let stamp = runtime
                .memory
                .lock()
                .map_err(|_| Error::Argument)?
                .cpu_write_stamp(::memory::GuestAddr::new(address), backing.size)
                .map_err(|_| Error::Argument)?;
            let Some(stamp) = stamp else {
                return Ok(ClearPreparation::Fallback(ClearFallback::CpuObservation));
            };
            Some(stamp)
        } else {
            None
        };
        let baseline = runtime.gpu_read(
            texture.storage,
            usize::try_from(geometry.size).map_err(|_| Error::Argument)?,
        )?;
        // Normal cache trimming during view allocation cannot retire or detach
        // an owner whose exact mask this transaction is about to transfer.
        for owner in &owners {
            self.protect_texture(owner.serial);
        }
        Ok(ClearPreparation::Ready(ClearOverwrite {
            serial,
            storage: texture.storage,
            backing,
            coverage: selected,
            baseline,
            stamp,
            owners,
            discarded_dirty_texels,
        }))
    }

    /// Call only after the corresponding full native clear records successfully.
    /// This updates ownership, never hardware/canonical completion or events.
    pub(in crate::native::replay) fn commit_clear_overwrite(
        &mut self,
        runtime: &Runtime,
        clear: ClearOverwrite,
    ) -> Result<(), Error> {
        let owner_count = clear.owners.len();
        for owner in clear.owners {
            let texture = self
                .textures
                .get_mut(&owner.serial)
                .ok_or(Error::Object(owner.serial))?;
            texture.source = None;
            if let Some(overwritten) = owner.overwritten {
                texture
                    .resident
                    .as_mut()
                    .ok_or(Error::Argument)?
                    .overwritten = overwritten;
            } else {
                runtime.track_resident_texture(owner.serial, None)?;
                texture.resident = None;
                self.texture_residents.remove(&owner.serial);
            }
        }
        let texture = self
            .textures
            .get_mut(&clear.serial)
            .ok_or(Error::Object(clear.serial))?;
        self.texture_cache.canonical_bytes -= texture.canonical_bytes;
        texture.canonical_bytes = clear.baseline.len() as u64;
        self.texture_cache.canonical_bytes += texture.canonical_bytes;
        texture.shadow.lock().map_err(|_| Error::Argument)?.replace(
            std::sync::Arc::new(clear.baseline),
            texture.image_generation,
        );
        texture.source = None;
        texture.resident = Some(Resident {
            backing: clear.backing,
            dirty: Vec::new(),
            pending_writes: Vec::new(),
            _dirty_lease: Default::default(),
            unsnapshotted: false,
            force_snapshot: false,
            prefix_snapshot: false,
            cpu_stamp: clear.stamp,
            overwritten: Vec::new(),
        });
        self.texture_residents.insert(clear.serial, clear.backing);
        static CLEARS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = CLEARS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if n.is_power_of_two() {
            eprintln!(
                "nvn: full clear ownership transactions={n} baseline_bytes={} prior_alias_owners={owner_count}; real GPU clear recorded without historical image upload/materialization, uncovered canonical bytes retained",
                clear.backing.size
            );
        }
        Ok(())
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

pub(super) fn merge(mut ranges: Vec<std::ops::Range<usize>>) -> Vec<std::ops::Range<usize>> {
    ranges.sort_unstable_by_key(|r| r.start);
    let mut out: Vec<std::ops::Range<usize>> = Vec::new();
    for range in ranges {
        if let Some(last) = out.last_mut().filter(|last| last.end >= range.start) {
            last.end = last.end.max(range.end);
        } else {
            out.push(range)
        }
    }
    out
}
