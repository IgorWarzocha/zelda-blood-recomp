use super::*;
use std::sync::atomic::{AtomicU64, Ordering};
mod damage;
mod groups;
use damage::Damage;
pub(super) use damage::Demand;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Producer {
    None,
    // Canonical Image authority covers every byte of this geometry.
    // A read-only native replica can share it without altering the plane.
    Shared,
    Exclusive,
}

struct Ready {
    geometry: Weak<AliasGeometry>,
    surface: u64,
    bounds: Range<u64>,
    pool_serial: Option<u64>,
    producer: Producer,
    damage: Damage,
    // Sorted by the original flag allocation. Re-admitting an effect must
    // reuse a surviving subscription rather than reactivate duplicate links.
    readers: Vec<Weak<AtomicU64>>,
    // Matches `Replicas::exclusive_identity` when an exclusive writer group
    // depends on this entry remaining clean (and Exclusive for writers).
    exclusive_gen: AtomicU64,
    // Unique `AliasGeometry::id`s of writers whose immutable tiled footprint
    // has already been fully marked into `damage` since last `Clean` admission.
    applied_damagers: [u64; 4],
    // Unique `AliasGeometry::id`s of bounding-box-overlapping writers proven
    // strictly disjoint from this immutable geometry's tiled runs.
    disjoint_writers: [u64; 4],
}

struct SizeClass {
    /// Sorted by `(start, id)`, storing `(start, end, id)` inline so
    /// non-overlapping candidates are rejected before touching `ready`.
    entries: Vec<(u64, u64, usize)>,
    chunks: planes::ImageChunkMap,
    min_start: u64,
    max_end: u64,
}

impl SizeClass {
    fn new(start: u64, end: u64, id: usize) -> Self {
        let mut chunks = planes::ImageChunkMap::default();
        chunks.mark_range(start, end);
        Self {
            entries: vec![(start, end, id)],
            chunks,
            min_start: start,
            max_end: end,
        }
    }
}

/// A replica records where its physical image is current independently of raw authority.
/// Weak geometry identity cannot be recycled while the entry exists.
pub(super) struct Replicas {
    ready: platform::fast_hash::FastHashMap<usize, Ready>,
    /// Active entries with `producer != Producer::None` (`Exclusive` or `Shared`).
    producers: Vec<(usize, Range<u64>)>,
    /// Index each envelope once in a fixed power-of-two size class with a
    /// conservative bounding envelope so disjoint raw writes skip BTreeSet walks.
    classes: [Option<SizeClass>; 64],
    classes_mask: u64,
    extents: Vec<Range<u64>>,
    extent_scratch: Vec<Range<u64>>,
    replica_chunks: planes::ImageChunkMap,
    replica_buckets: [u64; 4],
    /// Per-pool count of live admitted replicas indexed by `pool_serial as usize`.
    pool_replica_counts: Vec<u32>,
    /// Replicas whose physical backing had no known pool serial at admission.
    unmapped_replica_count: u32,
    unmapped_min_start: u64,
    unmapped_max_end: u64,
    stale_removes: u32,
    min_start: u64,
    max_end: u64,
    admissions: u64,
    admit_gen: u64,
    identity: u64,
    exclusive_identity: u64,
    damage_epoch: u64,
    membership_slots: usize,
    group_admissions: usize,
}

impl Default for Replicas {
    fn default() -> Self {
        Self {
            ready: platform::fast_hash::FastHashMap::default(),
            producers: Vec::new(),
            classes: [const { None }; 64],
            classes_mask: 0,
            extents: Vec::new(),
            extent_scratch: Vec::new(),
            replica_chunks: planes::ImageChunkMap::default(),
            replica_buckets: [0; 4],
            pool_replica_counts: Vec::new(),
            unmapped_replica_count: 0,
            unmapped_min_start: u64::MAX,
            unmapped_max_end: 0,
            stale_removes: 0,
            min_start: u64::MAX,
            max_end: 0,
            admissions: 0,
            admit_gen: 1,
            identity: 0,
            exclusive_identity: 0,
            damage_epoch: 1,
            membership_slots: 0,
            group_admissions: 0,
        }
    }
}

#[inline]
fn record_recent_id(slots: &mut [u64; 4], id: u64) {
    if !slots.contains(&id) {
        slots[3] = slots[2];
        slots[2] = slots[1];
        slots[1] = slots[0];
        slots[0] = id;
    }
}

#[inline]
fn drop_producer(producers: &mut Vec<(usize, Range<u64>)>, id: usize) {
    if let Some(pos) = producers.iter().position(|(pid, _)| *pid == id) {
        producers.swap_remove(pos);
    }
}

fn class(r: &Range<u64>) -> u32 {
    (r.end - r.start)
        .saturating_sub(1)
        .checked_ilog2()
        .map_or(0, |v| (v + 1).min(63))
}

impl Replicas {
    #[inline]
    pub(super) fn owner_identity(&self) -> u64 {
        self.identity
    }

    #[inline]
    pub(super) fn admit_gen(&self) -> u64 {
        self.admit_gen
    }

    #[inline]
    pub(super) fn damage_epoch(&self) -> u64 {
        self.damage_epoch
    }

    #[inline]
    fn bump_damage_epoch(&mut self) {
        self.damage_epoch = self.damage_epoch.wrapping_add(1).max(1);
    }

    fn entry(&self, image: &Image) -> Option<&Ready> {
        self.ready
            .get(&(Arc::as_ptr(&image.geometry) as usize))
            .filter(|r| r.surface == image.surface.identity())
    }

    pub(super) fn demand<'a>(&'a self, image: &Image) -> Demand<'a> {
        self.entry(image)
            .map_or(Demand::First, |r| r.damage.demand())
    }

    pub(super) fn owns(&self, image: &Image) -> bool {
        self.entry(image)
            .is_some_and(|r| r.producer != Producer::None)
    }

    /// O(1) 2 MiB-chunk + per-pool replica check to bypass `invalidate` for
    /// buffer-only pools and image-free regions of mixed mega-pools.
    #[inline]
    pub(super) fn pool_may_have_replicas(&self, serial: u64, range: &Range<u64>) -> bool {
        if self.classes_mask == 0 || range.is_empty() {
            return false;
        }
        if !self
            .replica_chunks
            .may_overlap_range(range.start, range.end)
        {
            return false;
        }
        if self
            .pool_replica_counts
            .get(serial as usize)
            .copied()
            .unwrap_or(0)
            != 0
        {
            return true;
        }
        self.unmapped_replica_count != 0
            && range.start < self.unmapped_max_end
            && range.end > self.unmapped_min_start
    }

    #[inline]
    fn may_overlap_extents(&self, range: &Range<u64>) -> bool {
        if range.is_empty()
            || self.classes_mask == 0
            || range.end <= self.min_start
            || range.start >= self.max_end
            || !self
                .replica_chunks
                .may_overlap_range(range.start, range.end)
            || !planes::buckets_intersect(
                self.replica_buckets,
                planes::range_buckets(range.start, range.end),
            )
        {
            return false;
        }
        let idx = self.extents.partition_point(|ext| ext.end <= range.start);
        self.extents
            .get(idx)
            .is_some_and(|ext| ext.start < range.end)
    }

    fn insert_extent(&mut self, range: Range<u64>) {
        if range.is_empty() {
            return;
        }
        self.replica_chunks.mark_range(range.start, range.end);
        self.replica_buckets = planes::buckets_or(
            self.replica_buckets,
            planes::range_buckets(range.start, range.end),
        );
        const MERGE_GAP: u64 = 4096;
        let idx = self
            .extents
            .partition_point(|ext| ext.end.saturating_add(MERGE_GAP) < range.start);
        if let Some(slot) = self.extents.get_mut(idx)
            && range.end.saturating_add(MERGE_GAP) >= slot.start
        {
            slot.start = slot.start.min(range.start);
            slot.end = slot.end.max(range.end);
            let mut end = idx + 1;
            while end < self.extents.len()
                && self.extents[end].start <= self.extents[idx].end.saturating_add(MERGE_GAP)
            {
                self.extents[idx].end = self.extents[idx].end.max(self.extents[end].end);
                end += 1;
            }
            if end > idx + 1 {
                self.extents.drain(idx + 1..end);
            }
        } else {
            self.extents.insert(idx, range);
        }
    }

    fn refresh_extents(&mut self) {
        self.extents.clear();
        self.replica_chunks.clear();
        self.replica_buckets = [0; 4];
        self.stale_removes = 0;
        self.extent_scratch.clear();
        self.extent_scratch
            .extend(self.ready.values().map(|r| r.bounds.clone()));
        self.extent_scratch.sort_unstable_by_key(|r| r.start);
        const MERGE_GAP: u64 = 4096;
        for range in self.extent_scratch.drain(..) {
            self.replica_chunks.mark_range(range.start, range.end);
            self.replica_buckets = planes::buckets_or(
                self.replica_buckets,
                planes::range_buckets(range.start, range.end),
            );
            if let Some(last) = self.extents.last_mut()
                && range.start <= last.end.saturating_add(MERGE_GAP)
            {
                last.end = last.end.max(range.end);
            } else {
                self.extents.push(range);
            }
        }
        if let (Some(first), Some(last)) = (self.extents.first(), self.extents.last()) {
            self.min_start = first.start;
            self.max_end = last.end;
        }
        let mut mask = self.classes_mask;
        while mask != 0 {
            let power = mask.trailing_zeros();
            mask &= mask - 1;
            if let Some(bucket) = self.classes[power as usize].as_mut() {
                bucket.chunks.clear();
                let mut max_end = 0u64;
                for &(s, e, _) in &bucket.entries {
                    bucket.chunks.mark_range(s, e);
                    max_end = max_end.max(e);
                }
                bucket.max_end = max_end;
            }
        }
    }

    #[inline]
    fn maybe_refresh_extents(&mut self) {
        let threshold = self.ready.len().max(1024).min(u32::MAX as usize) as u32;
        if self.stale_removes >= threshold {
            self.refresh_extents();
        }
    }

    /// Conservative O(1)-filtered check for whether any live image replica
    /// overlaps `range`, used to prove hoisted CPU seeds cannot race image reads.
    pub(super) fn overlaps(&self, range: &Range<u64>) -> bool {
        if !self.may_overlap_extents(range) {
            return false;
        }
        let mut mask = self.classes_mask;
        while mask != 0 {
            let power = mask.trailing_zeros();
            mask &= mask - 1;
            let bucket = self.classes[power as usize].as_ref().unwrap();
            if range.end <= bucket.min_start
                || range.start >= bucket.max_end
                || !bucket.chunks.may_overlap_range(range.start, range.end)
            {
                continue;
            }
            let max = 1u64.checked_shl(power).unwrap_or(u64::MAX);
            let first = range.start.saturating_sub(max - 1);
            let lo = bucket.entries.partition_point(|&(s, _, _)| s < first);
            for &(s, e, id) in &bucket.entries[lo..] {
                if s >= range.end {
                    break;
                }
                if e <= range.start {
                    continue;
                }
                debug_assert!(!matches!(self.ready.get(&id).unwrap().damage, Damage::Full));
                return true;
            }
        }
        false
    }

    /// Old replicas are invalidated even if the canonical owner can remain in
    /// place. An exclusive producer has already invalidated every foreign reader.
    pub(super) fn begin_write(&mut self, image: &Image) -> bool {
        let id = Arc::as_ptr(&image.geometry) as usize;
        let surface = image.surface.identity();
        let (producer, solo_in_pool) = match self.ready.get(&id).filter(|r| r.surface == surface) {
            Some(r) => {
                if r.producer == Producer::Exclusive {
                    return true;
                }
                let solo = r.pool_serial.is_some_and(|s| {
                    self.pool_replica_counts
                        .get(s as usize)
                        .copied()
                        .unwrap_or(0)
                        <= 1
                        && (self.unmapped_replica_count == 0
                            || r.bounds.end <= self.unmapped_min_start
                            || r.bounds.start >= self.unmapped_max_end)
                });
                (r.producer, solo)
            }
            None => (Producer::None, false),
        };
        if !solo_in_pool {
            self.invalidate_ranges(&image.geometry.ranges, Some(image), false);
        }
        let ready = self
            .ready
            .get_mut(&id)
            .expect("operation admitted its writer");
        let was_none = ready.producer == Producer::None;
        ready.producer = Producer::Exclusive;
        if was_none {
            self.producers.push((id, ready.bounds.clone()));
        }
        producer != Producer::None
    }

    pub(super) fn admit(&mut self, image: &Image, pool_serial: Option<u64>) {
        self.admit_gen = self.admit_gen.wrapping_add(1).max(1);
        let id = Arc::as_ptr(&image.geometry) as usize;
        if let Some(ready) = self.ready.get_mut(&id) {
            if ready.surface == image.surface.identity() {
                ready.damage = Damage::Clean;
                ready.applied_damagers = [0; 4];
                return;
            }
            self.remove(id);
        }
        let span = bounds(image);
        let power = class(&span) as usize;
        if let Some(bucket) = &mut self.classes[power] {
            let pos = bucket
                .entries
                .partition_point(|&(s, _, eid)| (s, eid) < (span.start, id));
            if bucket
                .entries
                .get(pos)
                .is_none_or(|&(s, _, eid)| (s, eid) != (span.start, id))
            {
                bucket.entries.insert(pos, (span.start, span.end, id));
            }
            bucket.chunks.mark_range(span.start, span.end);
            bucket.min_start = bucket.min_start.min(span.start);
            bucket.max_end = bucket.max_end.max(span.end);
        } else {
            self.classes[power] = Some(SizeClass::new(span.start, span.end, id));
            self.classes_mask |= 1u64 << power;
        }
        self.min_start = self.min_start.min(span.start);
        self.max_end = self.max_end.max(span.end);
        self.insert_extent(span.clone());
        let serial = pool_serial.or_else(|| image.geometry.cpu.as_ref().map(|(p, _)| p.serial));
        if let Some(s) = serial {
            let idx = s as usize;
            if idx >= self.pool_replica_counts.len() {
                self.pool_replica_counts.resize(idx + 1, 0);
            }
            self.pool_replica_counts[idx] = self.pool_replica_counts[idx].saturating_add(1);
        } else {
            self.unmapped_replica_count = self.unmapped_replica_count.saturating_add(1);
            self.unmapped_min_start = self.unmapped_min_start.min(span.start);
            self.unmapped_max_end = self.unmapped_max_end.max(span.end);
        }
        self.ready.insert(
            id,
            Ready {
                geometry: Arc::downgrade(&image.geometry),
                surface: image.surface.identity(),
                bounds: span,
                pool_serial: serial,
                producer: Producer::None,
                damage: Damage::Clean,
                readers: Vec::new(),
                exclusive_gen: AtomicU64::new(0),
                applied_damagers: [0; 4],
                disjoint_writers: [0; 4],
            },
        );
        self.admissions += 1;
        if self.admissions >= self.ready.len().max(4096) as u64 {
            self.admissions = 0;
            let expired: Vec<_> = self
                .ready
                .iter()
                .filter_map(|(&id, r)| (r.geometry.strong_count() == 0).then_some(id))
                .collect();
            for id in expired {
                self.remove_inner(id);
            }
            self.maybe_refresh_extents();
        }
    }

    pub(super) fn invalidate(&mut self, range: &Range<u64>, writer: Option<&Image>) {
        self.invalidate_ranges(std::slice::from_ref(range), writer, false);
    }

    pub(super) fn retire(&mut self, range: &Range<u64>) {
        self.invalidate_ranges(std::slice::from_ref(range), None, true);
    }

    fn invalidate_ranges(&mut self, ranges: &[Range<u64>], writer: Option<&Image>, retire: bool) {
        let Some(first) = ranges.first() else {
            return;
        };
        let envelope = first.start..ranges.last().unwrap().end;
        if !self.may_overlap_extents(&envelope) {
            return;
        }
        let mut stale = Vec::new();
        let excl_id = self.exclusive_identity;
        let mut bump_exclusive = false;
        let mut damaged_any = false;
        let writing = writer.map(|image| {
            (
                image.surface.identity(),
                Arc::as_ptr(&image.geometry) as usize,
            )
        });
        let writing_surface = writing.map(|(surface, _)| surface);
        let writing_id = writing.map(|(_, id)| id);
        let writer_geom_id = (!retire)
            .then(|| writer.map(|image| image.geometry.id))
            .flatten();
        let mut mask = self.classes_mask;
        while mask != 0 {
            let power = mask.trailing_zeros();
            mask &= mask - 1;
            let bucket = self.classes[power as usize].as_ref().unwrap();
            if envelope.end <= bucket.min_start
                || envelope.start >= bucket.max_end
                || !bucket
                    .chunks
                    .may_overlap_range(envelope.start, envelope.end)
            {
                continue;
            }
            let max = 1u64.checked_shl(power).unwrap_or(u64::MAX);
            let first = envelope.start.saturating_sub(max - 1);
            let lo = bucket.entries.partition_point(|&(s, _, _)| s < first);
            for &(s, e, id) in &bucket.entries[lo..] {
                if s >= envelope.end {
                    break;
                }
                if e <= envelope.start {
                    continue;
                }
                if writing_id == Some(id) {
                    continue;
                }
                let r = self.ready.get_mut(&id).unwrap();
                if writing == Some((r.surface, id))
                    || (!retire
                        && Some(r.surface) == writing_surface
                        && r.producer == Producer::None)
                {
                    continue;
                }
                if let Some(wgid) = writer_geom_id
                    && (r.disjoint_writers.contains(&wgid)
                        || (!r.damage.is_clean()
                            && r.producer == Producer::None
                            && (excl_id == 0
                                || r.exclusive_gen.load(Ordering::Relaxed) != excl_id)
                            && r.applied_damagers.contains(&wgid)))
                {
                    continue;
                }
                debug_assert!(!matches!(r.damage, Damage::Full));
                let Some(geometry) = r.geometry.upgrade() else {
                    stale.push(id);
                    continue;
                };
                if retire || Some(r.surface) == writing_surface {
                    if ranges
                        .iter()
                        .any(|range| geometry_intersects(&geometry, range))
                    {
                        if retire {
                            stale.push(id);
                        } else if r.producer != Producer::None {
                            // A different region of the same physical surface
                            // observes its native write. Only the ledger owner changed.
                            r.producer = Producer::None;
                            drop_producer(&mut self.producers, id);
                            if excl_id != 0 && r.exclusive_gen.load(Ordering::Relaxed) == excl_id {
                                bump_exclusive = true;
                            }
                        }
                    } else if let Some(wgid) = writer_geom_id {
                        record_recent_id(&mut r.disjoint_writers, wgid);
                    }
                } else {
                    let clean = r.damage.is_clean();
                    if r.damage.mark(&geometry.ranges, ranges) {
                        if matches!(r.damage, Damage::Full) {
                            stale.push(id);
                        } else {
                            if let Some(wgid) = writer_geom_id {
                                record_recent_id(&mut r.applied_damagers, wgid);
                            }
                            if r.producer != Producer::None {
                                r.producer = Producer::None;
                                drop_producer(&mut self.producers, id);
                            }
                            if excl_id != 0 && r.exclusive_gen.load(Ordering::Relaxed) == excl_id {
                                bump_exclusive = true;
                            }
                            if clean {
                                r.clear_readers(self.identity);
                                damaged_any = true;
                            }
                        }
                    } else if let Some(wgid) = writer_geom_id {
                        if clean {
                            record_recent_id(&mut r.disjoint_writers, wgid);
                        } else {
                            record_recent_id(&mut r.applied_damagers, wgid);
                        }
                    }
                }
            }
        }
        for id in stale {
            self.remove_inner(id);
        }
        if damaged_any {
            self.bump_damage_epoch();
        }
        if bump_exclusive && self.exclusive_identity == excl_id {
            self.bump_exclusive_identity();
        }
        self.maybe_refresh_extents();
    }

    /// An image replica shares unchanged authority. An actual image-to-raw
    /// export replaces the affected canonical Image plane with Mirrored.
    pub(super) fn represented_elsewhere(&mut self, ranges: &[Range<u64>], to_raw: bool) {
        if self.producers.is_empty() {
            return;
        }
        let Some(first) = ranges.first() else {
            return;
        };
        let envelope = first.start..ranges.last().unwrap().end;
        if envelope.end <= self.min_start || envelope.start >= self.max_end {
            return;
        }
        let excl_id = self.exclusive_identity;
        let mut bump_exclusive = false;
        let mut i = 0;
        while i < self.producers.len() {
            let id = self.producers[i].0;
            if !overlap(&self.producers[i].1, &envelope) {
                i += 1;
                continue;
            }
            let ready = self.ready.get_mut(&id).unwrap();
            if (ready.producer == Producer::Exclusive
                || to_raw && ready.producer == Producer::Shared)
                && touches(ready, ranges)
            {
                if excl_id != 0 && ready.exclusive_gen.load(Ordering::Relaxed) == excl_id {
                    bump_exclusive = true;
                }
                if to_raw {
                    ready.producer = Producer::None;
                    self.producers.swap_remove(i);
                    self.bump_damage_epoch();
                    continue;
                }
                ready.producer = Producer::Shared;
            }
            i += 1;
        }
        if bump_exclusive {
            self.bump_exclusive_identity();
        }
    }

    fn remove(&mut self, id: usize) {
        self.remove_inner(id);
        self.maybe_refresh_extents();
    }

    fn remove_inner(&mut self, id: usize) {
        let removed = self.ready.remove(&id).unwrap();
        if removed.producer != Producer::None {
            drop_producer(&mut self.producers, id);
        }
        if let Some(s) = removed.pool_serial {
            if let Some(count) = self.pool_replica_counts.get_mut(s as usize) {
                *count = count.saturating_sub(1);
            }
        } else {
            self.unmapped_replica_count = self.unmapped_replica_count.saturating_sub(1);
            if self.unmapped_replica_count == 0 {
                self.unmapped_min_start = u64::MAX;
                self.unmapped_max_end = 0;
            }
        }
        self.membership_slots -= removed.readers.capacity();
        removed.clear_readers(self.identity);
        self.bump_damage_epoch();
        if self.exclusive_identity != 0
            && removed.exclusive_gen.load(Ordering::Relaxed) == self.exclusive_identity
        {
            self.bump_exclusive_identity();
        }
        let span = removed.bounds;
        let power = class(&span) as usize;
        let bucket = self.classes[power].as_mut().unwrap();
        if let Ok(pos) = bucket
            .entries
            .binary_search_by_key(&(span.start, id), |&(s, _, eid)| (s, eid))
        {
            bucket.entries.remove(pos);
        }
        if bucket.entries.is_empty() {
            self.classes[power] = None;
            self.classes_mask &= !(1u64 << power);
            if self.classes_mask == 0 {
                self.min_start = u64::MAX;
                self.max_end = 0;
                self.extents.clear();
                self.replica_chunks.clear();
                self.replica_buckets = [0; 4];
                self.stale_removes = 0;
                return;
            }
        } else {
            bucket.min_start = bucket.entries[0].0;
        }
        self.stale_removes = self.stale_removes.saturating_add(1);
    }
}

impl Ready {
    fn clear_readers(&self, identity: u64) {
        for reader in self.readers.iter().filter_map(Weak::upgrade) {
            let _ = reader.compare_exchange(identity, 0, Ordering::Relaxed, Ordering::Relaxed);
        }
    }
}

fn touches(ready: &Ready, ranges: &[Range<u64>]) -> bool {
    ready.geometry.upgrade().is_none_or(|geometry| {
        // One range is the common raw-write case. For sparse transfers, each
        // exact run uses the original geometry's ordered intersection query.
        ranges
            .iter()
            .any(|range| geometry_intersects(&geometry, range))
    })
}

pub(super) fn bounds(image: &Image) -> Range<u64> {
    let r = &image.geometry.ranges;
    r.first().map_or(0, |r| r.start)..r.last().map_or(0, |r| r.end)
}

pub(super) fn intersects(image: &Image, span: &Range<u64>) -> bool {
    geometry_intersects(&image.geometry, span)
}

pub(super) fn geometry_intersects(image: &AliasGeometry, span: &Range<u64>) -> bool {
    let ranges = &image.ranges;
    let i = ranges.partition_point(|r| r.end <= span.start);
    ranges.get(i).is_some_and(|r| r.start < span.end)
}

/// Positive proof over a retained operation's complete potential writer set.
/// A later sampled-material selection may remove writers, never add them.
#[derive(Clone)]
pub(super) struct WriterProof(Option<Arc<[Image]>>);

impl WriterProof {
    #[inline]
    pub(super) fn empty() -> Self {
        Self(None)
    }

    #[inline]
    pub(super) fn images(&self) -> &[Image] {
        self.0.as_deref().unwrap_or(&[])
    }

    pub(super) fn admit<'a>(
        raw: impl Iterator<Item = nvn::PhysicalAccess> + Clone,
        writers: impl Iterator<Item = &'a Access>,
    ) -> Option<Self> {
        let images = check_writers(raw.map(|r| r.address..r.address + r.size), writers).ok()?;
        Some(if images.is_empty() {
            Self(None)
        } else {
            Self(Some(images.into_iter().cloned().collect()))
        })
    }

    pub(super) fn admit_ranges<'a>(
        raw: &[Range<u64>],
        writers: impl Iterator<Item = &'a Access>,
    ) -> Option<Self> {
        let images = check_writers(raw.iter().cloned(), writers).ok()?;
        Some(if images.is_empty() {
            Self(None)
        } else {
            Self(Some(images.into_iter().cloned().collect()))
        })
    }
}

pub(super) fn check_writers<'a>(
    raw: impl Iterator<Item = Range<u64>> + Clone,
    writers: impl Iterator<Item = &'a Access>,
) -> Result<Vec<&'a Image>, BootFault> {
    let mut prior: Vec<&Image> = Vec::new();
    for access in writers {
        debug_assert!(access.write);
        let image = &access.image;
        if prior.contains(&image) {
            continue;
        }
        if raw.clone().any(|range| intersects(image, &range)) {
            return Err(unsupported(
                "NVN alias",
                "one native operation writes both image and raw bytes",
            ));
        }
        for &other in &prior {
            if other.surface.identity() != image.surface.identity()
                && overlap(&bounds(image), &bounds(other))
                && other.geometry.ranges.iter().any(|r| intersects(image, r))
            {
                return Err(unsupported(
                    "NVN alias",
                    "one native operation writes two image interpretations",
                ));
            }
        }
        prior.push(image);
    }
    Ok(prior)
}
