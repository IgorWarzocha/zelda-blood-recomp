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
        self.by_phys.insert(drop_start, (phys.start, phys.end, serial));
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

pub(super) struct Planes {
    all: Intervals<OwnerPlane>,
    // Exact set of bytes whose current owner in `all` is `OwnerPlane::Image(_)`.
    // Keeps `refresh_image_extents` proportional to live images instead of scanning all raw ranges.
    live_images: Intervals<()>,
    // Sorted, coalesced conservative superset of `Image` intervals in `all`
    // for L1-resident negative filtering across raw-buffer alias probes.
    image_extents: Vec<Range<u64>>,
    // Conservative 256-bit 16 MiB bucket mask matching `nvn::physical::inputs::range_buckets`.
    image_buckets: [u64; 4],
    // Per-pool live image interval count indexed by `pool_serial as usize`.
    pool_live_images: Vec<u32>,
    // Per-pool monotonic image mutation epoch indexed by `pool_serial as usize`.
    pool_image_epochs: Vec<u64>,
    // Inner approximation of up to 4 disjoint `OwnerPlane::Raw` spans per pool paired
    // with the pool's image epoch when recorded.
    pool_raw_span: Vec<Option<(u64, smallvec::SmallVec<[Range<u64>; 4]>)>>,
    // Images whose backing pool was not registered in `PoolIndex` at insertion time.
    unmapped_image_count: u32,
    stale_removes: u32,
    image_insert_gen: u64,
    // Conservative bounding envelope and 16 MiB bucket mask of all entries in `all`,
    // allowing `Planes::commit` to skip `live_images.remove_overlaps` when disjoint.
    all_bounds: Option<Range<u64>>,
    all_buckets: [u64; 4],
}

impl Default for Planes {
    fn default() -> Self {
        Self {
            all: Intervals::default(),
            live_images: Intervals::default(),
            image_extents: Vec::new(),
            image_buckets: [0; 4],
            pool_live_images: Vec::new(),
            pool_image_epochs: Vec::new(),
            pool_raw_span: Vec::new(),
            unmapped_image_count: 0,
            stale_removes: 0,
            image_insert_gen: next_image_gen(),
            all_bounds: None,
            all_buckets: [0; 4],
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

    #[inline]
    pub(super) fn pool_live_image_count(&self, serial: u64) -> u32 {
        self.pool_live_images
            .get(serial as usize)
            .copied()
            .unwrap_or(0)
    }

    #[inline]
    pub(super) fn pool_image_epoch(&self, serial: u64) -> u64 {
        self.pool_image_epochs
            .get(serial as usize)
            .copied()
            .unwrap_or(0)
    }

    #[inline]
    pub(super) fn pool_covers_raw(&self, serial: u64, range: &Range<u64>) -> bool {
        let epoch = self.pool_image_epoch(serial);
        self.pool_raw_span
            .get(serial as usize)
            .and_then(Option::as_ref)
            .is_some_and(|(recorded, spans)| {
                *recorded == epoch
                    && spans
                        .iter()
                        .any(|span| span.start <= range.start && range.end <= span.end)
            })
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

    fn note_pool_image(&mut self, serial: Option<u64>, range: &Range<u64>) {
        if let Some(s) = serial {
            let idx = s as usize;
            if idx >= self.pool_live_images.len() {
                self.pool_live_images.resize(idx + 1, 0);
                self.pool_image_epochs.resize(idx + 1, 0);
            }
            self.pool_live_images[idx] = self.pool_live_images[idx].saturating_add(1);
            self.pool_image_epochs[idx] = self.pool_image_epochs[idx].wrapping_add(1);
            if let Some(raw) = self.pool_raw_span.get_mut(idx) {
                *raw = None;
            }
        } else {
            self.unmapped_image_count = self.unmapped_image_count.saturating_add(1);
            self.clear_pool_raw(None, range);
        }
    }

    fn push_raw_span(spans: &mut smallvec::SmallVec<[Range<u64>; 4]>, range: &Range<u64>) {
        for span in spans.iter_mut() {
            if range.start <= span.end && span.start <= range.end {
                span.start = span.start.min(range.start);
                span.end = span.end.max(range.end);
                return;
            }
        }
        if spans.len() < 4 {
            spans.push(range.clone());
        } else if let Some(smallest) = spans.iter_mut().min_by_key(|s| s.end - s.start)
            && range.end - range.start > smallest.end - smallest.start
        {
            *smallest = range.clone();
        }
    }

    fn note_pool_raw(&mut self, serial: Option<u64>, range: &Range<u64>) {
        let Some(s) = serial else {
            return;
        };
        let idx = s as usize;
        let epoch = self.pool_image_epoch(s);
        if idx >= self.pool_raw_span.len() {
            self.pool_raw_span.resize(idx + 1, None);
        }
        match &mut self.pool_raw_span[idx] {
            Some((recorded, spans)) if *recorded == epoch => {
                Self::push_raw_span(spans, range);
            }
            slot => {
                let mut spans = smallvec::SmallVec::new();
                spans.push(range.clone());
                *slot = Some((epoch, spans));
            }
        }
    }

    fn clear_pool_raw(&mut self, serial: Option<u64>, range: &Range<u64>) {
        if let Some(s) = serial {
            if let Some(slot) = self.pool_raw_span.get_mut(s as usize) {
                *slot = None;
            }
        } else {
            for slot in &mut self.pool_raw_span {
                if let Some((_, spans)) = slot.as_mut() {
                    spans.retain(|s| !(s.start < range.end && range.start < s.end));
                    if spans.is_empty() {
                        *slot = None;
                    }
                }
            }
        }
    }

    fn clear_all_pool_images(&mut self) {
        self.pool_live_images.fill(0);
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
            self.image_buckets =
                buckets_or(self.image_buckets, range_buckets(range.start, range.end));
            self.image_insert_gen = next_image_gen();
            self.image_extents.insert(idx, range);
        }
    }

    pub fn maybe_refresh_image_extents(&mut self, pool_index: &PoolIndex) {
        if !self.live_images.any() {
            self.image_extents.clear();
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
        self.image_buckets = [0; 4];
        self.clear_all_pool_images();
        self.stale_removes = 0;
        if !self.live_images.any() {
            return;
        }
        for (range, ()) in self.live_images.ranges() {
            self.image_buckets = buckets_or(self.image_buckets, range_buckets(range.start, range.end));
            if let Some(s) = pool_index.serial_for_range(range.start, range.end) {
                let idx = s as usize;
                if idx >= self.pool_live_images.len() {
                    self.pool_live_images.resize(idx + 1, 0);
                    self.pool_image_epochs.resize(idx + 1, 0);
                }
                self.pool_live_images[idx] = self.pool_live_images[idx].saturating_add(1);
                self.pool_image_epochs[idx] = self.pool_image_epochs[idx].wrapping_add(1);
                if let Some(raw) = self.pool_raw_span.get_mut(idx) {
                    *raw = None;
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
    }

    pub fn set(&mut self, range: Range<u64>, value: OwnerPlane, pool_index: &PoolIndex) {
        self.note_all(&range);
        match &value {
            OwnerPlane::Image(image) => {
                let serial = Self::image_pool_serial(image, pool_index);
                self.live_images.set(range.clone(), ());
                self.insert_image_extent(range.clone());
                self.note_pool_image(serial, &range);
            }
            OwnerPlane::Raw => {
                let serial = pool_index.serial_for_range(range.start, range.end);
                if self.may_have_image(&range) {
                    self.live_images.remove(range.clone());
                    if !self.live_images.any() {
                        self.image_extents.clear();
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
                let serial = pool_index.serial_for_range(range.start, range.end);
                self.clear_pool_raw(serial, &range);
                if self.may_have_image(&range) {
                    self.live_images.remove(range.clone());
                    if !self.live_images.any() {
                        self.image_extents.clear();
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
            let span = first.start..last.end;
            let serial = pool_index.serial_for_range(span.start, span.end);
            if !matches!(value, OwnerPlane::Raw) {
                self.clear_pool_raw(serial, &span);
            }
            if self.may_have_image(&span) {
                self.live_images.remove_disjoint(ranges);
                if !self.live_images.any() {
                    self.image_extents.clear();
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
        if !self.pool_raw_span.is_empty() || !overlay.pool_raw_span.is_empty() {
            let len = self.pool_raw_span.len().max(overlay.pool_raw_span.len());
            if self.pool_raw_span.len() < len {
                self.pool_raw_span.resize(len, None);
            }
            for (idx, slot) in self.pool_raw_span.iter_mut().enumerate() {
                if overlay
                    .pool_live_images
                    .get(idx)
                    .copied()
                    .unwrap_or(0)
                    != 0
                {
                    *slot = None;
                    continue;
                }
                let epoch = self.pool_image_epochs.get(idx).copied().unwrap_or(0);
                if let Some((recorded, spans)) = slot.as_mut() {
                    if *recorded != epoch {
                        *slot = None;
                    } else {
                        spans.retain(|existing| {
                            !overlay
                                .all
                                .overlaps(existing.clone())
                                .any(|(_, plane)| !matches!(plane, OwnerPlane::Raw))
                        });
                        if spans.is_empty() {
                            *slot = None;
                        }
                    }
                }
                if let Some((_, ov_spans)) =
                    overlay.pool_raw_span.get(idx).and_then(Option::as_ref)
                {
                    let (_, dst) = slot.get_or_insert_with(|| (epoch, smallvec::SmallVec::new()));
                    for ov_raw in ov_spans {
                        Self::push_raw_span(dst, ov_raw);
                    }
                }
            }
        }
        // Any range written in `overlay.all` masks prior live image ownership;
        // `overlay.live_images` restores the exact image ranges from the overlay.
        let had_live_images = self.live_images.any();
        let may_overlap_live_images = had_live_images
            && overlay.all_bounds.as_ref().is_some_and(|bounds| {
                buckets_intersect(self.image_buckets, overlay.all_buckets)
                    && self.may_have_image(bounds)
            });
        if may_overlap_live_images {
            self.live_images.remove_overlaps(&overlay.all);
        }
        if overlay.live_images.any() {
            self.live_images.merge_overlay(overlay.live_images, |_| true);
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
        self.all.merge_overlay(overlay.all, |_| true);
        if !self.live_images.any() {
            self.image_extents.clear();
            self.image_buckets = [0; 4];
            self.clear_all_pool_images();
            self.stale_removes = 0;
            return;
        }
        if overlay.pool_live_images.len() > self.pool_live_images.len() {
            self.pool_live_images.resize(overlay.pool_live_images.len(), 0);
            self.pool_image_epochs.resize(overlay.pool_live_images.len(), 0);
        }
        for (idx, &count) in overlay.pool_live_images.iter().enumerate() {
            if count != 0 {
                self.pool_live_images[idx] = self.pool_live_images[idx].saturating_add(count);
                self.pool_image_epochs[idx] = self.pool_image_epochs[idx].wrapping_add(1);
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
