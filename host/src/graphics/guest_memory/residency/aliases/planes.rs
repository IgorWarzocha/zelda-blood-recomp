//! One byte-authority owner with an L1-resident extent index of unmirrored Image members.
//! Raw consumers probe only `image_extents` before scanning `all`.
use super::*;

/// Identifies one committed byte domain between physical retirements.
pub(super) struct CoverageEpoch(pub(super) u64);

impl Default for CoverageEpoch {
    fn default() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// Disjoint physical-BDA → pool-serial index maintained by `Aliases`.
#[derive(Clone, Default)]
pub(super) struct PoolIndex {
    /// Sorted, disjoint `(phys_start, phys_end, serial)`.
    by_phys: Vec<(u64, u64, u64)>,
    /// Direct lookup by `serial as usize` -> `Option<Range<u64>>`.
    by_serial: Vec<Option<Range<u64>>>,
}

impl PoolIndex {
    pub(super) fn register(&mut self, serial: u64, phys: Range<u64>) -> bool {
        if phys.is_empty() {
            return false;
        }
        let idx = serial as usize;
        if let Some(Some(existing)) = self.by_serial.get(idx)
            && *existing == phys
        {
            return false;
        }
        if idx >= self.by_serial.len() {
            self.by_serial.resize(idx + 1, None);
        }
        self.by_serial[idx] = Some(phys.clone());
        let pos = self.by_phys.partition_point(|&(s, _, _)| s < phys.start);
        // Remove any stale overlapping physical intervals (e.g. from retired pools).
        let mut drop_start = pos;
        while drop_start > 0 && self.by_phys[drop_start - 1].1 > phys.start {
            drop_start -= 1;
        }
        let mut drop_end = pos;
        while drop_end < self.by_phys.len() && self.by_phys[drop_end].0 < phys.end {
            drop_end += 1;
        }
        if drop_start < drop_end {
            self.by_phys.drain(drop_start..drop_end);
        }
        self.by_phys
            .insert(drop_start, (phys.start, phys.end, serial));
        true
    }

    pub(super) fn retire(&mut self, range: &Range<u64>) {
        if self.by_phys.is_empty() || range.is_empty() {
            return;
        }
        self.by_phys.retain(|&(s, e, serial)| {
            if s < range.end && range.start < e {
                if let Some(slot) = self.by_serial.get_mut(serial as usize) {
                    *slot = None;
                }
                false
            } else {
                true
            }
        });
    }

    #[inline]
    pub(super) fn serial_for_range_cached(
        &self,
        cache: &mut (u64, u64, u64),
        start: u64,
        end: u64,
    ) -> Option<u64> {
        if start >= end {
            return None;
        }
        if cache.0 < cache.1 && cache.0 <= start && end <= cache.1 {
            return Some(cache.2);
        }
        if self.by_phys.is_empty() {
            return None;
        }
        let pos = self.by_phys.partition_point(|&(_, e, _)| e <= start);
        let &(s, e, serial) = self.by_phys.get(pos)?;
        if s <= start && end <= e {
            *cache = (s, e, serial);
            Some(serial)
        } else {
            None
        }
    }

    #[inline]
    pub(super) fn serial_for_range(&self, start: u64, end: u64) -> Option<u64> {
        if self.by_phys.is_empty() || start >= end {
            return None;
        }
        let pos = self.by_phys.partition_point(|&(_, e, _)| e <= start);
        let &(s, e, serial) = self.by_phys.get(pos)?;
        (s <= start && end <= e).then_some(serial)
    }
}

#[inline]
fn next_image_gen() -> u64 {
    static NEXT_IMAGE_GEN: AtomicU64 = AtomicU64::new(1);
    NEXT_IMAGE_GEN.fetch_add(1, Ordering::Relaxed)
}

/// Compact zero-allocation set of pool serials (`0..512` stored inline as an
/// 8-word bitmask; rare serials `>= 512` spill to an optional sorted `Vec`).
#[derive(Clone, Default)]
pub(super) struct PoolSet {
    bits: [u64; 8],
    high: Option<Box<Vec<u64>>>,
}

impl PoolSet {
    #[inline]
    pub(in crate::graphics::guest_memory::residency) fn clear(&mut self) {
        self.bits = [0; 8];
        if let Some(high) = &mut self.high {
            high.clear();
        }
    }

    #[inline]
    pub(super) fn insert(&mut self, serial: u64) {
        if serial < 512 {
            let w = (serial >> 6) as usize;
            self.bits[w] |= 1u64 << (serial & 63);
            return;
        }
        self.insert_high(serial);
    }

    #[cold]
    fn insert_high(&mut self, serial: u64) {
        let v = self
            .high
            .get_or_insert_with(|| Box::new(Vec::with_capacity(8)));
        if let Err(pos) = v.binary_search(&serial) {
            v.insert(pos, serial);
        }
    }

    #[inline]
    pub(super) fn union_from(&mut self, other: &Self) {
        for i in 0..8 {
            self.bits[i] |= other.bits[i];
        }
        if let Some(other_high) = &other.high
            && !other_high.is_empty()
        {
            self.union_high(other_high);
        }
    }

    #[cold]
    fn union_high(&mut self, other_high: &[u64]) {
        let v = self
            .high
            .get_or_insert_with(|| Box::new(Vec::with_capacity(other_high.len())));
        if v.is_empty() {
            v.extend_from_slice(other_high);
            return;
        }
        for &s in other_high {
            if let Err(pos) = v.binary_search(&s) {
                v.insert(pos, s);
            }
        }
    }

    #[inline]
    pub(super) fn all_empty_in(&self, pool_live_images: &[u32]) -> bool {
        let len = pool_live_images.len();
        for (w, &word) in self.bits.iter().enumerate() {
            let mut bits = word;
            let base = w << 6;
            while bits != 0 {
                let idx = base + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                if idx < len && pool_live_images[idx] != 0 {
                    return false;
                }
            }
        }
        if let Some(high) = &self.high {
            for &serial in high.iter() {
                if pool_live_images.get(serial as usize).copied().unwrap_or(0) != 0 {
                    return false;
                }
            }
        }
        true
    }
}

/// 2 MiB chunk granularity (`1 << 21`), packed 64 chunks (128 MiB) per `u64` segment.
const IMAGE_CHUNK_SHIFT: u32 = 21;
const IMAGE_SEG_BITS: u32 = 6;

/// Compact L1-resident sparse 2 MiB-chunk occupancy bitmap over 64-bit physical space.
/// Entries are sorted by `seg = addr >> 27`; bit `(addr >> 21) & 63` is set iff a
/// tracked range overlaps that 2 MiB chunk. `seg_mask` is a 64-bit bloom filter over
/// `seg & 63` for 2-instruction disjoint rejection.
#[derive(Clone, Default)]
pub(in crate::graphics::guest_memory::residency) struct ImageChunkMap {
    seg_mask: u64,
    segs: smallvec::SmallVec<[(u64, u64); 16]>,
}

impl ImageChunkMap {
    #[inline]
    pub(in crate::graphics::guest_memory::residency) fn clear(&mut self) {
        self.seg_mask = 0;
        self.segs.clear();
    }

    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        self.segs.is_empty()
    }

    #[inline]
    pub(super) fn or_seg(&mut self, seg: u64, bits: u64) {
        if bits == 0 {
            return;
        }
        let bit = 1u64 << (seg & 63);
        let maybe_present = (self.seg_mask & bit) != 0;
        self.seg_mask |= bit;
        let slice = self.segs.as_mut_slice();
        let len = slice.len();
        if len == 0 {
            self.segs.push((seg, bits));
            return;
        }
        let last = &mut slice[len - 1];
        if last.0 == seg {
            last.1 |= bits;
            return;
        }
        if last.0 < seg {
            self.segs.push((seg, bits));
            return;
        }
        if len <= 16 {
            if maybe_present {
                for entry in slice.iter_mut() {
                    if entry.0 == seg {
                        entry.1 |= bits;
                        return;
                    }
                    if entry.0 > seg {
                        break;
                    }
                }
            }
            let pos = self
                .segs
                .as_slice()
                .iter()
                .position(|&(s, _)| s > seg)
                .unwrap_or(len);
            self.segs.insert(pos, (seg, bits));
            return;
        }
        match slice.binary_search_by_key(&seg, |&(s, _)| s) {
            Ok(idx) => slice[idx].1 |= bits,
            Err(idx) => self.segs.insert(idx, (seg, bits)),
        }
    }

    #[inline]
    pub(in crate::graphics::guest_memory::residency) fn mark_range(
        &mut self,
        start: u64,
        end: u64,
    ) {
        if start >= end {
            return;
        }
        let first_chunk = start >> IMAGE_CHUNK_SHIFT;
        let last_chunk = (end - 1) >> IMAGE_CHUNK_SHIFT;
        let first_seg = first_chunk >> IMAGE_SEG_BITS;
        let last_seg = last_chunk >> IMAGE_SEG_BITS;
        let first_bit = (first_chunk & 63) as u32;
        let last_bit = (last_chunk & 63) as u32;
        if first_seg == last_seg {
            let count = last_bit - first_bit + 1;
            let mask = if count == 64 {
                u64::MAX
            } else {
                ((1u64 << count) - 1) << first_bit
            };
            self.or_seg(first_seg, mask);
            return;
        }
        self.or_seg(first_seg, u64::MAX << first_bit);
        for seg in (first_seg + 1)..last_seg {
            self.or_seg(seg, u64::MAX);
        }
        let tail_mask = if last_bit == 63 {
            u64::MAX
        } else {
            (1u64 << (last_bit + 1)) - 1
        };
        self.or_seg(last_seg, tail_mask);
    }

    #[inline]
    pub(super) fn union_from(&mut self, other: &Self) {
        let src = other.segs.as_slice();
        if src.is_empty() {
            return;
        }
        if self.segs.is_empty() {
            self.seg_mask = other.seg_mask;
            self.segs.extend_from_slice(src);
            return;
        }
        self.seg_mask |= other.seg_mask;
        // Fast monotonic cursor walk when `other` is already a subset of `self`
        // (common across draws in one chunk); falls back to insert only for new segments.
        let mut pos = 0usize;
        for &(seg, bits) in src {
            let slice = self.segs.as_mut_slice();
            let len = slice.len();
            while pos < len && slice[pos].0 < seg {
                pos += 1;
            }
            if pos < len && slice[pos].0 == seg {
                slice[pos].1 |= bits;
                pos += 1;
            } else {
                self.segs.insert(pos, (seg, bits));
                pos += 1;
            }
        }
    }

    #[inline]
    pub(in crate::graphics::guest_memory::residency) fn may_overlap_range(
        &self,
        start: u64,
        end: u64,
    ) -> bool {
        if self.seg_mask == 0 || start >= end {
            return false;
        }
        let first_chunk = start >> IMAGE_CHUNK_SHIFT;
        let last_chunk = (end - 1) >> IMAGE_CHUNK_SHIFT;
        let first_seg = first_chunk >> IMAGE_SEG_BITS;
        let last_seg = last_chunk >> IMAGE_SEG_BITS;
        if first_seg == last_seg {
            if (self.seg_mask & (1u64 << (first_seg & 63))) == 0 {
                return false;
            }
            let segs = self.segs.as_slice();
            let first_bit = (first_chunk & 63) as u32;
            let last_bit = (last_chunk & 63) as u32;
            let count = last_bit - first_bit + 1;
            let mask = if count == 64 {
                u64::MAX
            } else {
                ((1u64 << count) - 1) << first_bit
            };
            if segs.len() == 1 {
                return segs[0].0 == first_seg && (segs[0].1 & mask) != 0;
            }
            if first_seg < segs[0].0 || first_seg > segs[segs.len() - 1].0 {
                return false;
            }
            let pos = if segs.len() <= 8 {
                let Some(idx) = segs.iter().position(|&(s, _)| s == first_seg) else {
                    return false;
                };
                idx
            } else {
                let Ok(idx) = segs.binary_search_by_key(&first_seg, |&(s, _)| s) else {
                    return false;
                };
                idx
            };
            return (segs[pos].1 & mask) != 0;
        }
        if last_seg < self.segs[0].0 || first_seg > self.segs[self.segs.len() - 1].0 {
            return false;
        }
        let first_bit = (first_chunk & 63) as u32;
        let last_bit = (last_chunk & 63) as u32;
        let pos = self.segs.partition_point(|&(s, _)| s < first_seg);
        for &(seg, bits) in &self.segs[pos..] {
            if seg > last_seg {
                break;
            }
            let mask = if seg == first_seg {
                u64::MAX << first_bit
            } else if seg == last_seg {
                if last_bit == 63 {
                    u64::MAX
                } else {
                    (1u64 << (last_bit + 1)) - 1
                }
            } else {
                u64::MAX
            };
            if (bits & mask) != 0 {
                return true;
            }
        }
        false
    }

    #[inline]
    pub(super) fn intersects(&self, other: &Self) -> bool {
        if (self.seg_mask & other.seg_mask) == 0 {
            return false;
        }
        let a = self.segs.as_slice();
        let b = other.segs.as_slice();
        if a[a.len() - 1].0 < b[0].0 || b[b.len() - 1].0 < a[0].0 {
            return false;
        }
        if b.len() == 1 {
            let (sb, bb) = b[0];
            let pos = if a.len() <= 8 {
                a.iter().position(|&(sa, _)| sa == sb)
            } else {
                a.binary_search_by_key(&sb, |&(sa, _)| sa).ok()
            };
            return pos.is_some_and(|i| (a[i].1 & bb) != 0);
        }
        if a.len() == 1 {
            let (sa, ba) = a[0];
            let pos = if b.len() <= 8 {
                b.iter().position(|&(sb, _)| sb == sa)
            } else {
                b.binary_search_by_key(&sa, |&(sb, _)| sb).ok()
            };
            return pos.is_some_and(|j| (ba & b[j].1) != 0);
        }
        let (mut i, mut j) = (0, 0);
        while i < a.len() && j < b.len() {
            let (sa, ba) = a[i];
            let (sb, bb) = b[j];
            if sa == sb {
                if (ba & bb) != 0 {
                    return true;
                }
                i += 1;
                j += 1;
            } else if sa < sb {
                i += 1;
            } else {
                j += 1;
            }
        }
        false
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RawOverlap {
    Disjoint,
    CoveredByRaw,
    OverlapsOther,
}

pub(super) struct Planes {
    all: Intervals<OwnerPlane>,
    // Exact set of bytes whose current owner in `all` is `OwnerPlane::Image(_)`.
    // Keeps `refresh_image_extents` proportional to live images instead of scanning all raw ranges.
    live_images: Intervals<()>,
    // Sorted, coalesced conservative superset of `Image` intervals in `all`
    // for L1-resident negative filtering across raw-buffer alias probes.
    image_extents: Vec<Range<u64>>,
    // L1-resident sparse 2 MiB-chunk live-VkImage occupancy bitmap so raw accesses
    // inside a mixed mega-pool skip alias walks when their 2 MiB chunks hold no live images.
    image_chunks: ImageChunkMap,
    // Conservative 256-bit 16 MiB bucket mask matching `nvn::physical::inputs::range_buckets`.
    image_buckets: [u64; 4],
    // Per-pool live image interval count indexed by `pool_serial as usize`.
    pool_live_images: Vec<u32>,
    // Inner approximation of up to 512 sorted, coalesced `OwnerPlane::Raw` spans
    // per pool. Precisely trimmed on overlapping non-Raw writes so unrelated images
    // in a mega-pool never wipe raw buffer coverage.
    pool_raw_span: Vec<Option<Vec<Range<u64>>>>,
    // Images whose backing pool was not registered in `PoolIndex` at insertion time.
    unmapped_image_count: u32,
    stale_removes: u32,
    image_insert_gen: u64,
    // Conservative bounding envelope, 16 MiB bucket mask, and 2 MiB chunk map of all
    // entries in `all`, allowing `Planes::commit` and `write_raw_plane_inner` to skip
    // `live_images.remove_overlaps` and `BTreeMap` probes when disjoint.
    all_bounds: Option<Range<u64>>,
    all_buckets: [u64; 4],
    all_chunks: ImageChunkMap,
    // Conservative bounding envelope, bucket mask, and small exact list of non-Raw
    // entries (`Image`/`CpuSeed`/`Mirrored`) in `all`, letting `Planes::commit`
    // skip `overlay.all.overlaps` scans against `self.pool_raw_span`.
    non_raw_bounds: Option<Range<u64>>,
    non_raw_buckets: [u64; 4],
    non_raw_ranges: smallvec::SmallVec<[Range<u64>; 8]>,
    non_raw_overflow: bool,
    // Exact set of pool indices with `Some(_)` in `pool_raw_span`.
    raw_span_pools: smallvec::SmallVec<[u32; 8]>,
    // Exact set of pool indices with nonzero `pool_live_images` (unless overflowed).
    live_image_pools: smallvec::SmallVec<[u32; 8]>,
    live_image_pools_overflow: bool,
    // True iff `all` may contain any non-`OwnerPlane::Image` entry (`Raw`/`CpuSeed`/`Mirrored`).
    has_non_image: bool,
    // 2 MiB-chunk occupancy of non-`OwnerPlane::Image` entries so `Planes::commit`
    // skips scanning `overlay.all` when raw writes don't touch accepted live-image chunks.
    non_image_chunks: ImageChunkMap,
}

impl Default for Planes {
    fn default() -> Self {
        Self {
            all: Intervals::default(),
            live_images: Intervals::default(),
            image_extents: Vec::new(),
            image_chunks: ImageChunkMap::default(),
            image_buckets: [0; 4],
            pool_live_images: Vec::new(),
            pool_raw_span: Vec::new(),
            unmapped_image_count: 0,
            stale_removes: 0,
            image_insert_gen: next_image_gen(),
            all_bounds: None,
            all_buckets: [0; 4],
            all_chunks: ImageChunkMap::default(),
            non_raw_bounds: None,
            non_raw_buckets: [0; 4],
            non_raw_ranges: smallvec::SmallVec::new(),
            non_raw_overflow: false,
            raw_span_pools: smallvec::SmallVec::new(),
            live_image_pools: smallvec::SmallVec::new(),
            live_image_pools_overflow: false,
            has_non_image: false,
            non_image_chunks: ImageChunkMap::default(),
        }
    }
}

#[inline]
pub(super) fn range_buckets(start: u64, end: u64) -> [u64; 4] {
    if start >= end {
        return [0; 4];
    }
    const SHIFT: u32 = 24;
    let first = start >> SHIFT;
    let last = (end - 1) >> SHIFT;
    if first == last {
        let idx = (first & 255) as usize;
        let mut mask = [0u64; 4];
        mask[idx >> 6] = 1u64 << (idx & 63);
        return mask;
    }
    if last - first >= 255 {
        return [u64::MAX; 4];
    }
    let mut mask = [0u64; 4];
    for b in first..=last {
        let idx = (b & 255) as usize;
        mask[idx >> 6] |= 1u64 << (idx & 63);
    }
    mask
}

#[inline]
pub(super) fn buckets_or(a: [u64; 4], b: [u64; 4]) -> [u64; 4] {
    [a[0] | b[0], a[1] | b[1], a[2] | b[2], a[3] | b[3]]
}

#[inline]
pub(super) fn buckets_intersect(a: [u64; 4], b: [u64; 4]) -> bool {
    ((a[0] & b[0]) | (a[1] & b[1]) | (a[2] & b[2]) | (a[3] & b[3])) != 0
}

// Only immutable ledger queries are exposed. All mutations below maintain
// the conservative image-extent index.
impl std::ops::Deref for Planes {
    type Target = Intervals<OwnerPlane>;
    fn deref(&self) -> &Self::Target {
        &self.all
    }
}

const MERGE_GAP: u64 = 4096;
const STALE_REFRESH_THRESHOLD: u32 = 512;
const MAX_POOL_RAW_SPANS: usize = 512;

impl Planes {
    #[inline]
    pub fn at_covering_or_hole_fast(
        &self,
        range: &Range<u64>,
    ) -> super::super::intervals::CoveringSpan<'_, OwnerPlane> {
        let Some(bounds) = self.all_bounds.as_ref() else {
            return super::super::intervals::CoveringSpan::Hole(0..u64::MAX);
        };
        if range.end <= bounds.start {
            return super::super::intervals::CoveringSpan::Hole(0..bounds.start);
        }
        if range.start >= bounds.end {
            return super::super::intervals::CoveringSpan::Hole(bounds.end..u64::MAX);
        }
        if !buckets_intersect(self.all_buckets, range_buckets(range.start, range.end))
            || !self.all_chunks.may_overlap_range(range.start, range.end)
        {
            return super::super::intervals::CoveringSpan::Hole(range.clone());
        }
        self.all.at_covering_or_hole(range)
    }

    #[inline]
    pub fn any_overlap_fast(&self, range: &Range<u64>) -> bool {
        let Some(bounds) = &self.all_bounds else {
            return false;
        };
        if range.end <= bounds.start || range.start >= bounds.end {
            return false;
        }
        if !buckets_intersect(self.all_buckets, range_buckets(range.start, range.end)) {
            return false;
        }
        if !self.all_chunks.may_overlap_range(range.start, range.end) {
            return false;
        }
        self.all.any_overlap(range.clone())
    }

    /// Single-search probe for `OwnerPlane::Raw` writes: checks `pool_covers_raw`
    /// first, then fast bounds/buckets/chunks rejection, then one `probe_covering`.
    #[inline]
    pub(super) fn probe_raw_overlap(
        &self,
        pool_serial: Option<u64>,
        range: &Range<u64>,
    ) -> RawOverlap {
        if pool_serial.is_some_and(|s| self.pool_covers_raw(s, range)) {
            return RawOverlap::CoveredByRaw;
        }
        let Some(bounds) = &self.all_bounds else {
            return RawOverlap::Disjoint;
        };
        if range.end <= bounds.start || range.start >= bounds.end {
            return RawOverlap::Disjoint;
        }
        if !buckets_intersect(self.all_buckets, range_buckets(range.start, range.end)) {
            return RawOverlap::Disjoint;
        }
        if !self.all_chunks.may_overlap_range(range.start, range.end) {
            return RawOverlap::Disjoint;
        }
        match self.all.probe_covering(range) {
            super::super::intervals::Covering::Disjoint => RawOverlap::Disjoint,
            super::super::intervals::Covering::Covered(OwnerPlane::Raw) => RawOverlap::CoveredByRaw,
            _ => RawOverlap::OverlapsOther,
        }
    }

    #[inline]
    pub fn has_any_images(&self) -> bool {
        !self.image_extents.is_empty()
    }

    #[inline]
    pub fn image_buckets(&self) -> [u64; 4] {
        self.image_buckets
    }

    #[inline]
    pub(super) fn image_chunks(&self) -> &ImageChunkMap {
        &self.image_chunks
    }

    #[inline]
    pub fn image_insert_gen(&self) -> u64 {
        self.image_insert_gen
    }

    #[inline]
    pub(super) fn exact_pool_live_images(&self) -> Option<&[u32]> {
        (!self.has_unmapped_images()).then_some(self.pool_live_images.as_slice())
    }

    #[inline]
    pub(super) fn pool_covers_raw(&self, serial: u64, range: &Range<u64>) -> bool {
        let Some(spans) = self
            .pool_raw_span
            .get(serial as usize)
            .and_then(Option::as_ref)
        else {
            return false;
        };
        let slice = spans.as_slice();
        if slice.len() <= 8 {
            for span in slice {
                if span.start > range.start {
                    return false;
                }
                if range.end <= span.end {
                    return true;
                }
            }
            return false;
        }
        let pos = slice.partition_point(|s| s.end < range.end);
        slice
            .get(pos)
            .is_some_and(|span| span.start <= range.start && range.end <= span.end)
    }

    #[inline]
    pub(super) fn pools_have_no_live_images(&self, pools: &PoolSet) -> bool {
        pools.all_empty_in(&self.pool_live_images)
    }

    #[inline]
    pub(super) fn has_unmapped_images(&self) -> bool {
        self.unmapped_image_count != 0
    }

    pub(super) fn on_pool_registered(&mut self, serial: u64, phys: &Range<u64>) {
        if self.unmapped_image_count != 0 && self.live_images.any_overlap(phys.clone()) {
            self.note_pool_image(Some(serial), phys);
        }
    }

    #[inline]
    fn clear_raw_span_slot(&mut self, idx: usize) {
        if let Some(raw) = self.pool_raw_span.get_mut(idx)
            && raw.take().is_some()
            && let Some(pos) = self.raw_span_pools.iter().position(|&p| p as usize == idx)
        {
            self.raw_span_pools.swap_remove(pos);
        }
    }

    #[inline]
    fn note_live_image_pool(&mut self, idx: usize) {
        if self.live_image_pools_overflow {
            return;
        }
        let Ok(id) = u32::try_from(idx) else {
            self.live_image_pools_overflow = true;
            return;
        };
        if !self.live_image_pools.contains(&id) {
            if self.live_image_pools.len() < 8 {
                self.live_image_pools.push(id);
            } else {
                self.live_image_pools_overflow = true;
            }
        }
    }

    #[inline]
    fn note_non_raw(&mut self, range: &Range<u64>) {
        if range.is_empty() {
            return;
        }
        match &mut self.non_raw_bounds {
            Some(bounds) => {
                bounds.start = bounds.start.min(range.start);
                bounds.end = bounds.end.max(range.end);
            }
            None => self.non_raw_bounds = Some(range.clone()),
        }
        self.non_raw_buckets =
            buckets_or(self.non_raw_buckets, range_buckets(range.start, range.end));
        if !self.non_raw_overflow {
            for existing in &mut self.non_raw_ranges {
                if range.start <= existing.end && existing.start <= range.end {
                    existing.start = existing.start.min(range.start);
                    existing.end = existing.end.max(range.end);
                    return;
                }
            }
            if self.non_raw_ranges.len() < 8 {
                self.non_raw_ranges.push(range.clone());
            } else {
                self.non_raw_overflow = true;
            }
        }
    }

    fn note_pool_image(&mut self, serial: Option<u64>, range: &Range<u64>) {
        if let Some(s) = serial {
            let idx = s as usize;
            if idx >= self.pool_live_images.len() {
                self.pool_live_images.resize(idx + 1, 0);
            }
            if self.pool_live_images[idx] == 0 {
                self.note_live_image_pool(idx);
            }
            self.pool_live_images[idx] = self.pool_live_images[idx].saturating_add(1);
            self.clear_pool_raw(Some(s), range);
        } else {
            self.unmapped_image_count = self.unmapped_image_count.saturating_add(1);
            self.clear_pool_raw(None, range);
        }
    }

    /// Maintain sorted, disjoint, maximally-coalesced raw spans up to `MAX_POOL_RAW_SPANS`.
    fn push_raw_span(spans: &mut Vec<Range<u64>>, range: &Range<u64>) {
        if range.is_empty() {
            return;
        }
        let pos = spans.partition_point(|s| s.end < range.start);
        if pos < spans.len() && spans[pos].start <= range.end {
            let lo = spans[pos].start.min(range.start);
            let mut hi = spans[pos].end.max(range.end);
            let mut merge_end = pos + 1;
            while merge_end < spans.len() && spans[merge_end].start <= hi {
                hi = hi.max(spans[merge_end].end);
                merge_end += 1;
            }
            spans[pos] = lo..hi;
            if merge_end > pos + 1 {
                spans.drain(pos + 1..merge_end);
            }
            return;
        }
        if spans.len() < MAX_POOL_RAW_SPANS {
            spans.insert(pos, range.clone());
            return;
        }
        let mut smallest_idx = 0usize;
        let mut smallest_len = spans[0].end - spans[0].start;
        for (i, s) in spans.iter().enumerate().skip(1) {
            let len = s.end - s.start;
            if len < smallest_len {
                smallest_len = len;
                smallest_idx = i;
            }
        }
        if range.end - range.start > smallest_len {
            spans.remove(smallest_idx);
            let new_pos = if smallest_idx < pos { pos - 1 } else { pos };
            spans.insert(new_pos, range.clone());
        }
    }

    fn note_pool_raw(&mut self, serial: Option<u64>, range: &Range<u64>) {
        let Some(s) = serial else {
            return;
        };
        let idx = s as usize;
        if idx >= self.pool_raw_span.len() {
            self.pool_raw_span.resize(idx + 1, None);
        }
        let was_none = self.pool_raw_span[idx].is_none();
        match &mut self.pool_raw_span[idx] {
            Some(spans) => {
                Self::push_raw_span(spans, range);
            }
            slot => {
                let mut spans = Vec::with_capacity(16);
                spans.push(range.clone());
                *slot = Some(spans);
            }
        }
        if was_none && let Ok(id) = u32::try_from(idx) {
            self.raw_span_pools.push(id);
        }
    }

    fn trim_raw_spans(spans: &mut Vec<Range<u64>>, range: &Range<u64>) {
        if range.is_empty() || spans.is_empty() {
            return;
        }
        let mut i = spans.partition_point(|s| s.end <= range.start);
        while i < spans.len() && spans[i].start < range.end {
            let ex_start = spans[i].start;
            let ex_end = spans[i].end;
            if ex_start < range.start && range.end < ex_end {
                let tail = range.end..ex_end;
                spans[i].end = range.start;
                if spans.len() < MAX_POOL_RAW_SPANS {
                    spans.insert(i + 1, tail);
                } else if tail.end - tail.start > range.start - ex_start {
                    spans[i] = tail;
                }
                break;
            } else if ex_start < range.start {
                spans[i].end = range.start;
                i += 1;
            } else if range.end < ex_end {
                spans[i].start = range.end;
                break;
            } else {
                spans.remove(i);
            }
        }
    }

    fn clear_pool_raw(&mut self, serial: Option<u64>, range: &Range<u64>) {
        if let Some(s) = serial {
            let idx = s as usize;
            let mut empty = false;
            if let Some(Some(spans)) = self.pool_raw_span.get_mut(idx) {
                Self::trim_raw_spans(spans, range);
                empty = spans.is_empty();
            }
            if empty {
                self.clear_raw_span_slot(idx);
            }
        } else {
            let mut i = 0;
            while i < self.raw_span_pools.len() {
                let idx = self.raw_span_pools[i] as usize;
                let mut empty = true;
                if let Some(spans) = self.pool_raw_span[idx].as_mut() {
                    Self::trim_raw_spans(spans, range);
                    empty = spans.is_empty();
                }
                if empty {
                    self.pool_raw_span[idx] = None;
                    self.raw_span_pools.swap_remove(i);
                } else {
                    i += 1;
                }
            }
        }
    }

    fn clear_all_pool_images(&mut self) {
        if !self.live_image_pools_overflow {
            for &id in &self.live_image_pools {
                if let Some(slot) = self.pool_live_images.get_mut(id as usize) {
                    *slot = 0;
                }
            }
        } else {
            self.pool_live_images.fill(0);
        }
        self.live_image_pools.clear();
        self.live_image_pools_overflow = false;
        self.unmapped_image_count = 0;
    }

    fn image_pool_serial(image: &Image, pool_index: &PoolIndex) -> Option<u64> {
        if let Some((pool, _)) = &image.geometry.cpu {
            return Some(pool.serial);
        }
        let first = image.geometry.ranges.first()?;
        let last = image.geometry.ranges.last()?;
        pool_index.serial_for_range(first.start, last.end)
    }

    /// Negative nomination only: the overlay may mask an accepted hit.
    #[inline]
    pub fn may_have_image(&self, range: &Range<u64>) -> bool {
        if self.image_extents.is_empty() || range.is_empty() {
            return false;
        }
        if !self.image_chunks.may_overlap_range(range.start, range.end) {
            return false;
        }
        if range.end <= self.image_extents[0].start
            || range.start >= self.image_extents[self.image_extents.len() - 1].end
        {
            return false;
        }
        if self.image_extents.len() <= 4 {
            return self
                .image_extents
                .iter()
                .any(|ext| ext.start < range.end && range.start < ext.end);
        }
        let idx = self
            .image_extents
            .partition_point(|ext| ext.end <= range.start);
        self.image_extents
            .get(idx)
            .is_some_and(|ext| ext.start < range.end)
    }

    /// Return the maximal gap disjoint from all tracked image extents around `range`,
    /// or `None` if an image extent overlaps `range`.
    #[inline]
    pub(super) fn image_free_gap(&self, range: &Range<u64>) -> Option<Range<u64>> {
        if range.is_empty() {
            return None;
        }
        if self.image_extents.is_empty() {
            return Some(0..u64::MAX);
        }
        let idx = self
            .image_extents
            .partition_point(|ext| ext.end <= range.start);
        if self
            .image_extents
            .get(idx)
            .is_some_and(|ext| ext.start < range.end)
        {
            return None;
        }
        let prev_end = idx
            .checked_sub(1)
            .map_or(0, |prev| self.image_extents[prev].end);
        let next_start = self
            .image_extents
            .get(idx)
            .map_or(u64::MAX, |ext| ext.start);
        Some(prev_end..next_start)
    }

    fn insert_image_extent(&mut self, range: Range<u64>) {
        if range.is_empty() {
            return;
        }
        let idx = self
            .image_extents
            .partition_point(|ext| ext.end.saturating_add(MERGE_GAP) < range.start);
        if let Some(slot) = self.image_extents.get_mut(idx)
            && range.end.saturating_add(MERGE_GAP) >= slot.start
        {
            if slot.start <= range.start && range.end <= slot.end {
                return;
            }
            self.image_chunks.mark_range(range.start, range.end);
            self.image_buckets =
                buckets_or(self.image_buckets, range_buckets(range.start, range.end));
            self.image_insert_gen = next_image_gen();
            slot.start = slot.start.min(range.start);
            slot.end = slot.end.max(range.end);
            let mut end = idx + 1;
            while end < self.image_extents.len()
                && self.image_extents[end].start
                    <= self.image_extents[idx].end.saturating_add(MERGE_GAP)
            {
                self.image_extents[idx].end =
                    self.image_extents[idx].end.max(self.image_extents[end].end);
                end += 1;
            }
            if end > idx + 1 {
                self.image_extents.drain(idx + 1..end);
            }
        } else {
            self.image_chunks.mark_range(range.start, range.end);
            self.image_buckets =
                buckets_or(self.image_buckets, range_buckets(range.start, range.end));
            self.image_insert_gen = next_image_gen();
            self.image_extents.insert(idx, range);
        }
    }

    pub fn maybe_refresh_image_extents(&mut self, pool_index: &PoolIndex) {
        if !self.live_images.any() {
            self.image_extents.clear();
            self.image_chunks.clear();
            self.image_buckets = [0; 4];
            self.clear_all_pool_images();
            self.stale_removes = 0;
        } else if self.stale_removes >= STALE_REFRESH_THRESHOLD {
            self.refresh_image_extents(pool_index);
        }
    }

    pub(super) fn reclassify_images(&mut self, pool_index: &PoolIndex) {
        self.stale_removes = self.stale_removes.max(1);
        self.refresh_image_extents(pool_index);
    }

    pub fn refresh_image_extents(&mut self, pool_index: &PoolIndex) {
        if self.stale_removes == 0 {
            return;
        }
        self.image_extents.clear();
        self.image_chunks.clear();
        self.image_buckets = [0; 4];
        self.clear_all_pool_images();
        self.stale_removes = 0;
        if !self.live_images.any() {
            return;
        }
        for (range, ()) in self.live_images.ranges() {
            self.image_chunks.mark_range(range.start, range.end);
            self.image_buckets =
                buckets_or(self.image_buckets, range_buckets(range.start, range.end));
            if let Some(s) = pool_index.serial_for_range(range.start, range.end) {
                let idx = s as usize;
                if idx >= self.pool_live_images.len() {
                    self.pool_live_images.resize(idx + 1, 0);
                }
                if self.pool_live_images[idx] == 0 && !self.live_image_pools_overflow {
                    match u32::try_from(idx) {
                        Ok(id) if !self.live_image_pools.contains(&id) => {
                            if self.live_image_pools.len() < 8 {
                                self.live_image_pools.push(id);
                            } else {
                                self.live_image_pools_overflow = true;
                            }
                        }
                        Ok(_) => {}
                        Err(_) => self.live_image_pools_overflow = true,
                    }
                }
                self.pool_live_images[idx] = self.pool_live_images[idx].saturating_add(1);
                if let Some(Some(spans)) = self.pool_raw_span.get_mut(idx) {
                    spans.retain(|existing| {
                        !(existing.start < range.end && range.start < existing.end)
                    });
                    if spans.is_empty() {
                        self.pool_raw_span[idx] = None;
                        if let Some(pos) =
                            self.raw_span_pools.iter().position(|&p| p as usize == idx)
                        {
                            self.raw_span_pools.swap_remove(pos);
                        }
                    }
                }
            } else {
                self.unmapped_image_count = self.unmapped_image_count.saturating_add(1);
            }
            if let Some(last) = self.image_extents.last_mut()
                && range.start <= last.end.saturating_add(MERGE_GAP)
            {
                last.end = last.end.max(range.end);
            } else {
                self.image_extents.push(range);
            }
        }
    }

    #[inline]
    fn note_all(&mut self, range: &Range<u64>) {
        if range.is_empty() {
            return;
        }
        match &mut self.all_bounds {
            Some(bounds) => {
                bounds.start = bounds.start.min(range.start);
                bounds.end = bounds.end.max(range.end);
            }
            None => self.all_bounds = Some(range.clone()),
        }
        self.all_buckets = buckets_or(self.all_buckets, range_buckets(range.start, range.end));
        self.all_chunks.mark_range(range.start, range.end);
    }

    pub fn set(&mut self, range: Range<u64>, value: OwnerPlane, pool_index: &PoolIndex) {
        let precomputed = match &value {
            OwnerPlane::Image(_) => None,
            _ => Some(pool_index.serial_for_range(range.start, range.end)),
        };
        self.set_with_serial(range, value, precomputed, pool_index);
    }

    pub fn set_with_serial(
        &mut self,
        range: Range<u64>,
        value: OwnerPlane,
        precomputed_serial: Option<Option<u64>>,
        pool_index: &PoolIndex,
    ) {
        self.note_all(&range);
        match &value {
            OwnerPlane::Image(image) => {
                self.note_non_raw(&range);
                let serial = Self::image_pool_serial(image, pool_index);
                self.live_images.set(range.clone(), ());
                self.insert_image_extent(range.clone());
                self.note_pool_image(serial, &range);
            }
            OwnerPlane::Raw => {
                self.has_non_image = true;
                self.non_image_chunks.mark_range(range.start, range.end);
                let serial = precomputed_serial
                    .unwrap_or_else(|| pool_index.serial_for_range(range.start, range.end));
                if self.may_have_image(&range) {
                    self.live_images.remove(range.clone());
                    if !self.live_images.any() {
                        self.image_extents.clear();
                        self.image_chunks.clear();
                        self.image_buckets = [0; 4];
                        self.clear_all_pool_images();
                        self.stale_removes = 0;
                    } else {
                        self.stale_removes = self.stale_removes.saturating_add(1);
                    }
                }
                self.note_pool_raw(serial, &range);
            }
            _ => {
                self.has_non_image = true;
                self.non_image_chunks.mark_range(range.start, range.end);
                self.note_non_raw(&range);
                let serial = precomputed_serial
                    .unwrap_or_else(|| pool_index.serial_for_range(range.start, range.end));
                self.clear_pool_raw(serial, &range);
                if self.may_have_image(&range) {
                    self.live_images.remove(range.clone());
                    if !self.live_images.any() {
                        self.image_extents.clear();
                        self.image_chunks.clear();
                        self.image_buckets = [0; 4];
                        self.clear_all_pool_images();
                        self.stale_removes = 0;
                    } else {
                        self.stale_removes = self.stale_removes.saturating_add(1);
                    }
                }
            }
        }
        self.all.set(range, value);
    }

    pub fn set_disjoint(
        &mut self,
        ranges: &[Range<u64>],
        value: OwnerPlane,
        pool_index: &PoolIndex,
    ) {
        if let OwnerPlane::Image(image) = &value {
            let serial = Self::image_pool_serial(image, pool_index);
            self.live_images.set_disjoint(ranges, ());
            if let (Some(first), Some(last)) = (ranges.first(), ranges.last()) {
                self.note_non_raw(&(first.start..last.end));
                // Tiled images arrive in sorted order; merge coalesced spans.
                let mut cur = first.clone();
                for r in &ranges[1..] {
                    if r.start <= cur.end.saturating_add(MERGE_GAP) {
                        cur.end = cur.end.max(r.end);
                    } else {
                        self.insert_image_extent(cur);
                        cur = r.clone();
                    }
                }
                self.insert_image_extent(cur);
                self.note_pool_image(serial, &(first.start..last.end));
            }
        } else if let (Some(first), Some(last)) = (ranges.first(), ranges.last()) {
            self.has_non_image = true;
            for r in ranges {
                self.non_image_chunks.mark_range(r.start, r.end);
            }
            let span = first.start..last.end;
            let serial = pool_index.serial_for_range(span.start, span.end);
            if !matches!(value, OwnerPlane::Raw) {
                self.note_non_raw(&span);
                self.clear_pool_raw(serial, &span);
            }
            if self.may_have_image(&span) {
                self.live_images.remove_disjoint(ranges);
                if !self.live_images.any() {
                    self.image_extents.clear();
                    self.image_chunks.clear();
                    self.image_buckets = [0; 4];
                    self.clear_all_pool_images();
                    self.stale_removes = 0;
                } else {
                    self.stale_removes = self.stale_removes.saturating_add(1);
                }
            }
        }
        if let (Some(first), Some(last)) = (ranges.first(), ranges.last()) {
            self.note_all(&(first.start..last.end));
        }
        self.all.set_disjoint(ranges, value);
    }

    pub fn remove(&mut self, range: Range<u64>, pool_index: &PoolIndex) {
        let serial = pool_index.serial_for_range(range.start, range.end);
        self.clear_pool_raw(serial, &range);
        if self.may_have_image(&range) {
            self.live_images.remove(range.clone());
            if !self.live_images.any() {
                self.image_extents.clear();
                self.image_chunks.clear();
                self.image_buckets = [0; 4];
                self.clear_all_pool_images();
                self.stale_removes = 0;
            } else {
                self.stale_removes = self.stale_removes.saturating_add(1);
            }
        }
        self.all.remove(range);
        if !self.all.any() {
            self.all_bounds = None;
            self.all_buckets = [0; 4];
            self.all_chunks.clear();
            self.non_raw_bounds = None;
            self.non_raw_buckets = [0; 4];
            self.non_raw_ranges.clear();
            self.non_raw_overflow = false;
            self.has_non_image = false;
            self.non_image_chunks.clear();
        }
    }

    pub fn commit(&mut self, overlay: Self, pool_index: &PoolIndex) {
        if !overlay.all.any() {
            return;
        }
        if !self.all.any() {
            // The overlay already describes the accepted state; no prior
            // coverage needs to survive.
            *self = overlay;
            self.maybe_refresh_image_extents(pool_index);
            return;
        }
        // Merge per-pool raw spans conservatively: invalidate any accepted raw span
        // overlapped by a non-Raw overlay range, and extend with Raw overlay spans.
        // Only touch pools that actually have active raw spans or overlay updates.
        if let Some(nr_bounds) = &overlay.non_raw_bounds
            && !self.raw_span_pools.is_empty()
        {
            let mut i = 0;
            while i < self.raw_span_pools.len() {
                let idx = self.raw_span_pools[i] as usize;
                let clear = if let Some(spans) = self.pool_raw_span[idx].as_mut() {
                    if !overlay.non_raw_overflow {
                        for nr in &overlay.non_raw_ranges {
                            Self::trim_raw_spans(spans, nr);
                        }
                    } else {
                        spans.retain(|existing| {
                            if existing.end <= nr_bounds.start || existing.start >= nr_bounds.end {
                                return true;
                            }
                            if !buckets_intersect(
                                overlay.non_raw_buckets,
                                range_buckets(existing.start, existing.end),
                            ) {
                                return true;
                            }
                            !overlay
                                .all
                                .overlaps(existing.clone())
                                .any(|(_, plane)| !matches!(plane, OwnerPlane::Raw))
                        });
                    }
                    spans.is_empty()
                } else {
                    true
                };
                if clear {
                    self.pool_raw_span[idx] = None;
                    self.raw_span_pools.swap_remove(i);
                } else {
                    i += 1;
                }
            }
        }
        if !overlay.raw_span_pools.is_empty() {
            if self.pool_raw_span.len() < overlay.pool_raw_span.len() {
                self.pool_raw_span.resize(overlay.pool_raw_span.len(), None);
            }
            for &raw_id in &overlay.raw_span_pools {
                let idx = raw_id as usize;
                let Some(ov_spans) = overlay.pool_raw_span.get(idx).and_then(Option::as_ref) else {
                    continue;
                };
                let was_none = self.pool_raw_span[idx].is_none();
                match &mut self.pool_raw_span[idx] {
                    Some(dst) => {
                        for ov_raw in ov_spans {
                            Self::push_raw_span(dst, ov_raw);
                        }
                    }
                    slot => {
                        let mut dst = Vec::with_capacity(ov_spans.len());
                        for ov_raw in ov_spans {
                            Self::push_raw_span(&mut dst, ov_raw);
                        }
                        *slot = Some(dst);
                    }
                }
                if was_none {
                    self.raw_span_pools.push(raw_id);
                }
            }
        }
        // Only non-Image entries in `overlay.all` remove prior live image ownership;
        // `overlay.live_images` restores/adds all Image ranges from the overlay.
        let had_live_images = self.live_images.any();
        let may_overlap_live_images = had_live_images
            && overlay.has_non_image
            && self.image_chunks.intersects(&overlay.non_image_chunks);
        if may_overlap_live_images {
            for (cut, plane) in overlay.all.ranges() {
                if !matches!(plane, OwnerPlane::Image(_)) && self.may_have_image(&cut) {
                    self.live_images.remove(cut);
                    if !self.live_images.any() {
                        break;
                    }
                }
            }
        }
        self.has_non_image |= overlay.has_non_image;
        if !overlay.non_image_chunks.is_empty() {
            self.non_image_chunks.union_from(&overlay.non_image_chunks);
        }
        if overlay.live_images.any() {
            self.live_images.merge_overlay_all(overlay.live_images);
        }
        if let Some(bounds) = overlay.all_bounds {
            match &mut self.all_bounds {
                Some(cur) => {
                    cur.start = cur.start.min(bounds.start);
                    cur.end = cur.end.max(bounds.end);
                }
                None => self.all_bounds = Some(bounds),
            }
        }
        self.all_buckets = buckets_or(self.all_buckets, overlay.all_buckets);
        self.all_chunks.union_from(&overlay.all_chunks);
        if let Some(bounds) = overlay.non_raw_bounds {
            match &mut self.non_raw_bounds {
                Some(cur) => {
                    cur.start = cur.start.min(bounds.start);
                    cur.end = cur.end.max(bounds.end);
                }
                None => self.non_raw_bounds = Some(bounds),
            }
            self.non_raw_buckets = buckets_or(self.non_raw_buckets, overlay.non_raw_buckets);
            if overlay.non_raw_overflow {
                self.non_raw_overflow = true;
            } else if !self.non_raw_overflow {
                for r in &overlay.non_raw_ranges {
                    if self.non_raw_ranges.len() < 8 {
                        self.non_raw_ranges.push(r.clone());
                    } else {
                        self.non_raw_overflow = true;
                        break;
                    }
                }
            }
        }
        self.all.merge_overlay_all(overlay.all);
        if !self.live_images.any() {
            self.image_extents.clear();
            self.image_chunks.clear();
            self.image_buckets = [0; 4];
            self.clear_all_pool_images();
            self.stale_removes = 0;
            return;
        }
        if !overlay.live_image_pools_overflow {
            if !overlay.live_image_pools.is_empty() {
                if overlay.pool_live_images.len() > self.pool_live_images.len() {
                    self.pool_live_images
                        .resize(overlay.pool_live_images.len(), 0);
                }
                for &id in &overlay.live_image_pools {
                    let idx = id as usize;
                    let count = overlay.pool_live_images[idx];
                    if count != 0 {
                        if self.pool_live_images[idx] == 0 {
                            self.note_live_image_pool(idx);
                        }
                        self.pool_live_images[idx] =
                            self.pool_live_images[idx].saturating_add(count);
                    }
                }
            }
        } else {
            if overlay.pool_live_images.len() > self.pool_live_images.len() {
                self.pool_live_images
                    .resize(overlay.pool_live_images.len(), 0);
            }
            for (idx, &count) in overlay.pool_live_images.iter().enumerate() {
                if count != 0 {
                    if self.pool_live_images[idx] == 0 {
                        self.note_live_image_pool(idx);
                    }
                    self.pool_live_images[idx] = self.pool_live_images[idx].saturating_add(count);
                }
            }
        }
        self.unmapped_image_count = self
            .unmapped_image_count
            .saturating_add(overlay.unmapped_image_count);
        for ext in overlay.image_extents {
            self.insert_image_extent(ext);
        }
        if may_overlap_live_images {
            self.stale_removes = self
                .stale_removes
                .saturating_add(overlay.stale_removes.max(1));
        } else {
            self.stale_removes = self.stale_removes.saturating_add(overlay.stale_removes);
        }
        self.maybe_refresh_image_extents(pool_index);
    }

    /// Preserve the original address order while omitting non-image members.
    /// Pending Raw/CpuSeed/Mirrored writes mask accepted image producers.
    pub fn visit_images(
        &self,
        overlay: &Self,
        range: Range<u64>,
        mut visit: impl FnMut(Range<u64>, &Image),
    ) {
        let self_has = self.may_have_image(&range);
        let overlay_has = overlay.may_have_image(&range);
        if !self_has && !overlay_has {
            return;
        }
        if !self_has {
            for (part, owner) in overlay.all.overlaps(range) {
                if let OwnerPlane::Image(image) = owner {
                    visit(part, image);
                }
            }
            return;
        }
        if !overlay.all.any_overlap(range.clone()) {
            for (part, owner) in self.all.overlaps(range) {
                if let OwnerPlane::Image(image) = owner {
                    visit(part, image);
                }
            }
            return;
        }
        self.all.visible(&overlay.all, range, |part, owner| {
            if let OwnerPlane::Image(image) = owner {
                visit(part, image);
            }
        });
    }
}
