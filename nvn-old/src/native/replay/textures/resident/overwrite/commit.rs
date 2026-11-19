//! Commit exact clear ownership, then retire superseded native allocations.
use super::*;
use crate::native::DeviceSession;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

impl Executor {
    /// Call only after the corresponding full native clear records successfully.
    /// Ownership transfer is not hardware/canonical completion or an event.
    pub(in crate::native::replay) fn commit_clear_overwrite(
        &mut self,
        runtime: &DeviceSession,
        clear: ClearOverwrite,
    ) -> Result<(), Error> {
        let owner_count = clear.owners.len();
        let mut retired_bytes = 0;
        for owner in clear.owners {
            let texture = self
                .memory
                .images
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
                self.memory.backings.remove(&owner.serial);
                if owner.retire_native {
                    // No old dirty texel survives and no suspended consumer
                    // retains this identity. Its definition survives in Runtime;
                    // Vulkan retains prior actual users until physical completion.
                    retired_bytes += texture.allocation_bytes;
                    self.retire_texture(owner.serial)?;
                }
            }
        }
        let texture = self
            .memory
            .images
            .get_mut(&clear.serial)
            .ok_or(Error::Object(clear.serial))?;
        self.memory.cache.canonical_bytes -= texture.canonical_bytes;
        texture.canonical_bytes = clear.baseline.len() as u64;
        self.memory.cache.canonical_bytes += texture.canonical_bytes;
        {
            let mut shadow = texture.shadow.lock().map_err(|_| Error::Argument)?;
            if clear.buffer.is_some() {
                // E matched the canonical capture over every cleared texel.
                // The actual full clear defines all their new values, so the
                // discarded buffer G is not an image input. Keep E as both
                // comparisons with the ORIGINAL validated CPU stamp; padding
                // remains outside this image's exact publication coverage.
                let baseline =
                    crate::native::replay::comparison::Comparison::from(clear.baseline.clone());
                shadow.replace_transferred(
                    baseline.clone(),
                    baseline,
                    texture.image_generation,
                    clear.stamp.clone(),
                );
            } else {
                shadow.replace(clear.baseline, texture.image_generation);
            }
        }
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
            cpu_source_stamp: None,
            overwritten: Vec::new(),
        });
        self.track_exact_texture_resident(clear.serial, clear.backing);
        if let Some(buffer) = clear.buffer {
            buffer.commit()?;
        }
        static CLEARS: AtomicU64 = AtomicU64::new(0);
        static RETIRED: AtomicU64 = AtomicU64::new(0);
        let n = CLEARS.fetch_add(1, Relaxed) + 1;
        let total_retired = RETIRED.fetch_add(retired_bytes, Relaxed) + retired_bytes;
        if n.is_power_of_two() {
            eprintln!(
                "nvn: full clear ownership transactions={n} baseline_bytes={} prior_alias_owners={owner_count} retired_native_bytes={retired_bytes} total_retired_native_bytes={total_retired}; immutable canonical evidence shared, superseded images retire through actual physical use, uncovered canonical bytes retained",
                clear.backing.size
            );
        }
        Ok(())
    }
}
