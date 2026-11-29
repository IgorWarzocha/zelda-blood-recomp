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
    // Sorted, coalesced conservative superset of `Image` intervals in `all`
    // for L1-resident negative filtering across raw-buffer alias probes.
    image_extents: Vec<Range<u64>>,
    stale_removes: u32,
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
        let idx = self
            .image_extents
            .partition_point(|ext| ext.end <= range.start);
        self.image_extents
            .get(idx)
            .is_some_and(|ext| ext.start < range.end)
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
        if !self.all.any() {
            self.image_extents.clear();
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
        self.stale_removes = 0;
        if !self.all.any() {
            return;
        }
        for (range, owner) in self.all.ranges() {
            if !matches!(owner, OwnerPlane::Image(_)) {
                continue;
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

    pub fn set(&mut self, range: Range<u64>, value: OwnerPlane) {
        if matches!(value, OwnerPlane::Image(_)) {
            self.insert_image_extent(range.clone());
        } else if self.may_have_image(&range) {
            self.stale_removes = self.stale_removes.saturating_add(1);
        }
        self.all.set(range, value);
    }

    pub fn set_disjoint(&mut self, ranges: &[Range<u64>], value: OwnerPlane) {
        if matches!(value, OwnerPlane::Image(_)) {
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
            self.stale_removes = self.stale_removes.saturating_add(1);
        }
        self.all.set_disjoint(ranges, value);
    }

    pub fn remove(&mut self, range: Range<u64>) {
        if self.may_have_image(&range) {
            self.stale_removes = self.stale_removes.saturating_add(1);
        }
        self.all.remove(range);
    }

    pub fn commit(&mut self, overlay: Self) {
        if !self.all.any() {
            // The overlay already describes the accepted state; no prior
            // coverage needs to survive.
            *self = overlay;
            if self.stale_removes >= STALE_REFRESH_THRESHOLD {
                self.refresh_image_extents();
            }
            return;
        }
        let mut changes = overlay.all.into_ranges().peekable();
        let mut runs = Vec::new();
        while let Some((range, owner)) = changes.next() {
            // A tiled image owns many disjoint runs. Apply its final overlay
            // as a group so unchanged runs stay intact.
            let tiled = matches!(owner, OwnerPlane::Image(_) | OwnerPlane::Mirrored(_));
            if !tiled || changes.peek().is_none_or(|(_, next)| *next != owner) {
                self.set(range, owner);
                continue;
            }
            runs.push(range);
            while let Some((range, _)) = changes.next_if(|(_, next)| *next == owner) {
                runs.push(range);
            }
            self.set_disjoint(&runs, owner);
            runs.clear();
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
