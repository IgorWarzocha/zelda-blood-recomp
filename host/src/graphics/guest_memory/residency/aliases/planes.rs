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

#[derive(Default)]
pub(super) struct Planes {
    all: Intervals<OwnerPlane>,
    // Exact set of bytes whose current owner in `all` is `OwnerPlane::Image(_)`.
    // Keeps `refresh_image_extents` proportional to live images instead of scanning all raw ranges.
    live_images: Intervals<()>,
    // Sorted, coalesced conservative superset of `Image` intervals in `all`
    // for L1-resident negative filtering across raw-buffer alias probes.
    image_extents: Vec<Range<u64>>,
    // Conservative 256-bit 4 MiB bucket mask matching `nvn::physical::inputs::range_buckets`.
    image_buckets: [u64; 4],
    stale_removes: u32,
    image_insert_gen: u64,
}

#[inline]
pub(super) fn range_buckets(start: u64, end: u64) -> [u64; 4] {
    if start >= end {
        return [0; 4];
    }
    const SHIFT: u32 = 22;
    let first = start >> SHIFT;
    let last = (end - 1) >> SHIFT;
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

impl Planes {
    #[inline]
    pub fn has_any_images(&self) -> bool {
        !self.image_extents.is_empty()
    }

    #[inline]
    pub fn image_buckets(&self) -> [u64; 4] {
        self.image_buckets
    }

    #[inline]
    pub fn image_insert_gen(&self) -> u64 {
        self.image_insert_gen
    }

    /// Negative nomination only: the overlay may mask an accepted hit.
    #[inline]
    pub fn may_have_image(&self, range: &Range<u64>) -> bool {
        if self.image_extents.is_empty() || range.is_empty() {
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
        self.image_buckets = buckets_or(self.image_buckets, range_buckets(range.start, range.end));
        self.image_insert_gen = self.image_insert_gen.wrapping_add(1);
        let idx = self
            .image_extents
            .partition_point(|ext| ext.end.saturating_add(MERGE_GAP) < range.start);
        if let Some(slot) = self.image_extents.get_mut(idx)
            && range.end.saturating_add(MERGE_GAP) >= slot.start
        {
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
            self.image_extents.insert(idx, range);
        }
    }

    pub fn maybe_refresh_image_extents(&mut self) {
        if !self.live_images.any() {
            self.image_extents.clear();
            self.image_buckets = [0; 4];
            self.stale_removes = 0;
        } else if self.stale_removes >= STALE_REFRESH_THRESHOLD {
            self.refresh_image_extents();
        }
    }

    pub fn refresh_image_extents(&mut self) {
        if self.stale_removes == 0 {
            return;
        }
        self.image_extents.clear();
        self.image_buckets = [0; 4];
        self.stale_removes = 0;
        if !self.live_images.any() {
            return;
        }
        for (range, ()) in self.live_images.ranges() {
            self.image_buckets = buckets_or(self.image_buckets, range_buckets(range.start, range.end));
            if let Some(last) = self.image_extents.last_mut()
                && range.start <= last.end.saturating_add(MERGE_GAP)
            {
                last.end = last.end.max(range.end);
            } else {
                self.image_extents.push(range);
            }
        }
    }

    pub fn set(&mut self, range: Range<u64>, value: OwnerPlane) {
        if matches!(value, OwnerPlane::Image(_)) {
            self.live_images.set(range.clone(), ());
            self.insert_image_extent(range.clone());
        } else if self.may_have_image(&range) {
            self.live_images.remove(range.clone());
            if !self.live_images.any() {
                self.image_extents.clear();
                self.image_buckets = [0; 4];
                self.stale_removes = 0;
            } else {
                self.stale_removes = self.stale_removes.saturating_add(1);
            }
        }
        self.all.set(range, value);
    }

    pub fn set_disjoint(&mut self, ranges: &[Range<u64>], value: OwnerPlane) {
        if matches!(value, OwnerPlane::Image(_)) {
            self.live_images.set_disjoint(ranges, ());
            if let Some(first) = ranges.first() {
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
            }
        } else if let (Some(first), Some(last)) = (ranges.first(), ranges.last())
            && self.may_have_image(&(first.start..last.end))
        {
            self.live_images.remove_disjoint(ranges);
            if !self.live_images.any() {
                self.image_extents.clear();
                self.image_buckets = [0; 4];
                self.stale_removes = 0;
            } else {
                self.stale_removes = self.stale_removes.saturating_add(1);
            }
        }
        self.all.set_disjoint(ranges, value);
    }

    pub fn remove(&mut self, range: Range<u64>) {
        if self.may_have_image(&range) {
            self.live_images.remove(range.clone());
            if !self.live_images.any() {
                self.image_extents.clear();
                self.image_buckets = [0; 4];
                self.stale_removes = 0;
            } else {
                self.stale_removes = self.stale_removes.saturating_add(1);
            }
        }
        self.all.remove(range);
    }

    pub fn commit(&mut self, overlay: Self) {
        if !overlay.all.any() {
            return;
        }
        if !self.all.any() {
            // The overlay already describes the accepted state; no prior
            // coverage needs to survive.
            *self = overlay;
            self.maybe_refresh_image_extents();
            return;
        }
        // Any range written in `overlay.all` masks prior live image ownership;
        // `overlay.live_images` restores the exact image ranges from the overlay.
        let had_live_images = self.live_images.any();
        if had_live_images {
            self.live_images.remove_overlaps(&overlay.all);
        }
        if overlay.live_images.any() {
            self.live_images.merge_overlay(overlay.live_images, |_| true);
        }
        self.all.merge_overlay(overlay.all, |_| true);
        if !self.live_images.any() {
            self.image_extents.clear();
            self.image_buckets = [0; 4];
            self.stale_removes = 0;
            return;
        }
        for ext in overlay.image_extents {
            self.insert_image_extent(ext);
        }
        if had_live_images {
            self.stale_removes = self
                .stale_removes
                .saturating_add(overlay.stale_removes.max(1));
        } else {
            self.stale_removes = self.stale_removes.saturating_add(overlay.stale_removes);
        }
        self.maybe_refresh_image_extents();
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
