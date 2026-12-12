//! Virtual render targets often move by a few GOBs between frames. The
//! allocation envelope of a later target says nothing about the bytes it
//! wrote. Use only the dense prefix of successful, unconditional clears.
use super::*;

impl ImageEntry {
    fn cleared_prefix(&self) -> Option<u64> {
        if self.desc.target != 1
            || self.desc.samples > 1
            || self.desc.is_linear()
            || self.meta.has_subresources
            || self.meta.compressed
            || self.meta.stencil
        {
            return None;
        }
        let format = layout::format_info(self.desc.format).ok()?;
        if format.expand_rgb || format.alpha_one || format.conversion != layout::Conversion::None {
            return None;
        }
        let g = self.layout.level_geometry(&self.desc, 0, 0).ok()?;
        if g.base != 0 || g.tile_d != 0 || g.slices != 1 || !g.row_bytes.is_multiple_of(64) {
            return None;
        }
        // A block-linear 2D tile row spans all 64-byte GOB columns.
        // Omit the trailing partial tile row, including all its pitch holes.
        let tile_rows = 8 << g.tile_h;
        let rows = g.rows / tile_rows * tile_rows;
        let bytes = u64::from(rows) * u64::from(g.row_bytes);
        (bytes != 0 && bytes <= self.layout.size).then_some(bytes)
    }
}

#[derive(Default)]
struct Coverage(Vec<Range<u64>>);

impl Coverage {
    fn add(&mut self, mut range: Range<u64>) {
        let first = self.0.partition_point(|r| r.end < range.start);
        let end = self.0.partition_point(|r| r.start <= range.end);
        if first == end {
            self.0.insert(first, range);
        } else {
            range.start = range.start.min(self.0[first].start);
            range.end = range.end.max(self.0[end - 1].end);
            self.0[first] = range;
            self.0.drain(first + 1..end);
        }
    }

    fn covers(&self, range: &Range<u64>) -> bool {
        let i = self.0.partition_point(|r| r.end <= range.start);
        self.0
            .get(i)
            .is_some_and(|r| r.start <= range.start && r.end >= range.end)
    }
}

impl Inner {
    pub(super) fn retire_overwritten(&mut self, rec: &mut DirectRecorder<'_>) {
        self.new_virtual_bytes = 0;
        let mut clears = Vec::new();
        let mut candidates = Vec::new();
        let mut sources: FastHashSet<_> = self
            .pending_direct_images
            .iter()
            .map(|&(src, _)| src)
            .collect();
        sources.extend(
            self.owners
                .values()
                .filter_map(|e| e.pending_from.map(|(src, _)| src)),
        );
        for &id in &self.virtual_ids {
            let e = &self.owners[&id];
            let Some(b) = &e.backing else { continue };
            if e.remapped || !e.pool.is_live() || !b.pool.is_live() {
                continue;
            }
            // Both original pool incarnations and the VA-to-physical
            // translation must agree. Any overlapping remap disqualifies
            // this image even when the replacement has identical addresses.
            let key = (
                e.pool.serial,
                b.pool_serial,
                i128::from(e.storage) - i128::from(b.offset),
            );
            let Some(written) = e.surface.last_write_value() else {
                continue;
            };
            let cleared = e.surface.last_clear_value();
            if cleared != 0
                && let Some(len) = e.cleared_prefix()
            {
                clears.push((cleared, key, b.offset..b.offset + len));
            }
            if e.direct_count == 0 && e.written_gen != 0 && !e.is_dirty() && !sources.contains(&id)
            {
                candidates.push((written, key, b.range(), id));
            }
        }
        // Include only accepted clears strictly after the old surface's
        // latest writer. Never infer ordering within a batch from alias hints.
        clears.sort_unstable_by_key(|c| c.0);
        candidates.sort_unstable_by_key(|c| std::cmp::Reverse(c.0));
        let mut covered = FastHashMap::<_, Coverage>::default();
        let mut retired = FastHashSet::default();
        let mut bytes = 0;
        for (written, key, range, id) in candidates {
            while clears.last().is_some_and(|c| c.0 > written) {
                let (_, k, r) = clears.pop().unwrap();
                covered.entry(k).or_default().add(r);
            }
            if !covered.get(&key).is_some_and(|c| c.covers(&range)) {
                continue;
            }
            let mut entry = self.owners.remove(&id).unwrap();
            let size = entry.surface.allocation_bytes();
            if let Err(surface) = rec.retire_if_unshared(entry.surface) {
                entry.surface = surface;
                self.owners.insert(id, entry);
                continue;
            }
            retired.insert(id);
            bytes += size;
        }
        if retired.is_empty() {
            return;
        }
        let keep = |id: &u64| !retired.contains(id);
        self.virtual_ids.retain(keep);
        self.dirty_virtual_backings.retain(keep);
        self.dirty_targets.retain(keep);
        self.pending_direct_raw.retain(keep);
        self.pending_direct_images.retain(|&(_, dst)| keep(&dst));
        self.recent_writers.retain(|id| keep(id));
        for entry in self.owners.values_mut() {
            entry.downstream_aliases.retain(|id| keep(id));
        }
        self.unflushed_to_raw.retain(|_, ids| {
            ids.retain(|id| keep(id));
            !ids.is_empty()
        });
        let pools = self.by_backing_pool.len();
        self.by_backing_pool.retain(|_, ids| {
            ids.retain(keep);
            !ids.is_empty()
        });
        if pools != self.by_backing_pool.len() {
            self.bump_image_pools_gen();
        }
        static AUDIT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if *AUDIT
            .get_or_init(|| std::env::var_os("ZELDA_GPU_MEMORY_AUDIT").is_some_and(|v| v == "1"))
        {
            eprintln!(
                "nvn.alias_retirement overwritten={} queued_bytes={bytes} virtual_live={}",
                retired.len(),
                self.virtual_ids.len()
            );
        }
    }
}
