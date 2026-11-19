//! Ordered attachment discard relinquishes texels, not physical GPU work.
use super::*;
use crate::native::DeviceSession;

impl Executor {
    pub(in crate::native::replay) fn discard_attachment(
        &mut self,
        runtime: &DeviceSession,
        attached: AttachedTexture,
    ) -> Result<(), Error> {
        let serial = attached.serial.value();
        let texture = runtime
            .shared
            .textures
            .get(&serial)
            .ok_or(Error::Object(serial))?;
        let d = texture.desc;
        let info = layout::format_info(d.format).map_err(texture_error)?;
        let geometry = texture.layout;
        let view = attached.view.ok_or(Error::Argument)?;
        if self
            .audit
            .world_readback(serial, self.memory.images.get(&serial).map_or(0, |t| t.id))?
            .is_some()
        {
            eager(
                1024,
                "discard retains the selected world observation attachment",
            );
            return Ok(());
        }
        // Both depth and stencil are discarded by the NVN operation. Restrict
        // native ownership cuts to the entire ordinary 2D subresource; complex
        // shapes retain their real writes rather than widening a discard mask.
        if self.audit.enabled()
            || !runtime.phase.recording()
            || !matches!(d.target, 1 | 7)
            || d.samples > 1
            || d.level_count() != 1
            || geometry.layers != 1
            || view.base_level != 0
            || view.min_layer != 0
            || info.block.width != 1
            || info.block.height != 1
            || (view.set_depth_stencil_mode && view.depth_stencil_mode != 0)
        {
            eager(
                128,
                "discard retains complex/view-selected/audited attachment contents",
            );
            return Ok(());
        }
        let spans = texture.spans(runtime, geometry.size)?;
        let [backing] = &spans[..] else {
            eager(256, "discard retains noncontiguous attachment contents");
            return Ok(());
        };
        let selected = self.texture_coverage(serial, d, 0, 0, 0..1)?;
        let candidates: Vec<_> = self
            .memory
            .backings
            .iter()
            .copied()
            .filter(|id| {
                span_overlaps(
                    &self.memory.images[id].resident.as_ref().unwrap().backing,
                    backing,
                )
            })
            .collect();
        let mut plans = Vec::new();
        for owner in candidates {
            let native = &self.memory.images[&owner];
            let resident = native.resident.as_ref().ok_or(Error::Argument)?;
            let cuts = overwrite::project(&selected, *backing, resident.backing)?;
            if cuts.is_empty() {
                continue;
            }
            if self.audit.world_readback(owner, native.id)?.is_some() {
                eager(
                    1024,
                    "discard retains the selected world observation attachment",
                );
                return Ok(());
            }
            // Already-recorded readbacks have immutable publication coverage.
            // Complete those generations before changing ownership; neither
            // discard nor reusing a heap can cancel a shader fault verdict.
            if native.progress.pending() {
                return Err(Error::blocked_on_replay(runtime.active_replay_epoch()?));
            }
            let mut overwritten = resident.overwritten.clone();
            overwritten.extend(cuts);
            let overwritten = overwrite::merge(overwritten);
            if overwritten.len() > 65536 {
                eager(512, "discard exact coverage fragmented beyond 65536 ranges");
                return Ok(());
            }
            let writes = resident.pending_writes.clone();
            let unsnapshotted = resident.unsnapshotted;
            let live = self.texture_write_coverage(runtime, owner, &writes)?;
            let remaining = super::super::coverage::subtract_ranges(&live, &overwritten);
            plans.push((
                owner,
                (unsnapshotted && !remaining.is_empty()).then_some(overwritten),
            ));
        }
        // No canonical read, zero fill, upload, or new writer is needed. The
        // application explicitly stopped requiring these texels. Canonical CPU
        // bytes remain untouched, including padding and independent CPU stores.
        let count = plans.len();
        for (owner, remaining) in plans {
            let texture = self
                .memory
                .images
                .get_mut(&owner)
                .ok_or(Error::Object(owner))?;
            texture.source = None;
            if let Some(cuts) = remaining {
                texture
                    .resident
                    .as_mut()
                    .ok_or(Error::Argument)?
                    .overwritten = cuts;
            } else {
                runtime.track_resident_texture(owner, None)?;
                texture.resident = None;
                self.memory.backings.remove(&owner);
                // A future use must reload canonical bytes. The retained GPU
                // allocation is not a source proof after ownership was dropped.
                texture
                    .shadow
                    .lock()
                    .map_err(|_| Error::Argument)?
                    .replace(Default::default(), 0);
                self.memory.cache.canonical_bytes -= texture.canonical_bytes;
                texture.canonical_bytes = 0;
            }
        }
        static DISCARDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = DISCARDS.fetch_add(1, Ordering::Relaxed) + 1;
        if n.is_power_of_two() {
            eprintln!(
                "nvn: ordered attachment discards={n} bytes={} prior_owners={count}; exact abandoned texels relinquished without canonical roundtrip, physical work and fault verdicts retained",
                geometry.size
            );
        }
        Ok(())
    }
}
