//! Seal each operation's exact transfer footprint once for ownership and encoding.
use super::{BootFault, Bridge, BridgeMask, Cut, Image, OwnerPlane, unsupported};
use platform::fast_hash::{FastHashMap, FastHashSet};
use std::{collections::BTreeMap, ops::Range, sync::Arc};

struct RawEntry {
    key: usize,
    image: Image,
    runs: Runs,
    full: bool,
}

#[derive(Default)]
struct RawCopies {
    entries: Vec<RawEntry>,
    last_raw: Option<(usize, usize)>,
}

impl RawCopies {
    #[inline]
    fn entry_index(&mut self, image: &Image) -> usize {
        let key = Arc::as_ptr(&image.geometry) as usize;
        if let Some((last_key, idx)) = self.last_raw
            && last_key == key
        {
            return idx;
        }
        if let Some(idx) = self.entries.iter().position(|entry| entry.key == key) {
            self.last_raw = Some((key, idx));
            return idx;
        }
        let idx = self.entries.len();
        self.entries.push(RawEntry {
            key,
            image: image.clone(),
            runs: Runs::default(),
            full: false,
        });
        self.last_raw = Some((key, idx));
        idx
    }

    #[inline]
    fn push(&mut self, image: &Image, range: Range<u64>) {
        let idx = self.entry_index(image);
        let entry = &mut self.entries[idx];
        if entry.full {
            return;
        }
        let geom = &entry.image.geometry.ranges;
        let hit_end = geom.last().is_some_and(|r| range.end == r.end);
        entry.runs.push(range);
        if hit_end {
            if !entry.runs.run_starts.is_empty() && entry.runs.ranges.len() >= geom.len() {
                entry.runs.seal();
            }
            if entry.runs.run_starts.is_empty()
                && entry.runs.ranges.len() == geom.len()
                && entry.runs.ranges == *geom
            {
                entry.full = true;
            }
        }
    }
}

/// Plane cursors already visit each destination's bytes in order. Fold
/// adjacent authority fragments at that boundary instead of sorting a second
/// copy of every source row. Independent raw readers append sorted sub-runs
/// that merge in linear time instead of quicksorting the full vector.
#[derive(Default)]
struct Runs {
    ranges: Vec<Range<u64>>,
    run_starts: Vec<usize>,
}

impl Runs {
    fn push(&mut self, part: Range<u64>) {
        if let Some(last) = self.ranges.last_mut() {
            if part.start < last.start {
                self.run_starts.push(self.ranges.len());
            } else if part.start <= last.end {
                last.end = last.end.max(part.end);
                return;
            }
        }
        self.ranges.push(part);
    }

    fn seal(&mut self) {
        if self.run_starts.is_empty() {
            return;
        }
        let mut bounds = Vec::with_capacity(self.run_starts.len() + 2);
        bounds.push(0);
        bounds.extend_from_slice(&self.run_starts);
        bounds.push(self.ranges.len());
        self.run_starts.clear();

        let mut src = std::mem::take(&mut self.ranges);
        let mut dst = Vec::with_capacity(src.len());
        let mut next_bounds = Vec::with_capacity(bounds.len());
        while bounds.len() > 2 {
            dst.clear();
            next_bounds.clear();
            next_bounds.push(0);
            let mut i = 0;
            while i + 2 < bounds.len() {
                let a = &src[bounds[i]..bounds[i + 1]];
                let b = &src[bounds[i + 1]..bounds[i + 2]];
                merge_coalesce_sorted(a, b, &mut dst);
                next_bounds.push(dst.len());
                i += 2;
            }
            if i + 1 < bounds.len() {
                dst.extend_from_slice(&src[bounds[i]..bounds[i + 1]]);
                next_bounds.push(dst.len());
            }
            std::mem::swap(&mut src, &mut dst);
            std::mem::swap(&mut bounds, &mut next_bounds);
        }
        self.ranges = src;
    }
}

fn merge_coalesce_sorted(a: &[Range<u64>], b: &[Range<u64>], out: &mut Vec<Range<u64>>) {
    let base = out.len();
    let mut ia = 0;
    let mut ib = 0;
    let mut push_coalesced = |r: Range<u64>| {
        if out.len() > base && r.start <= out[out.len() - 1].end {
            let last = out.last_mut().unwrap();
            last.end = last.end.max(r.end);
        } else {
            out.push(r);
        }
    };
    while ia < a.len() && ib < b.len() {
        if a[ia].start <= b[ib].start {
            push_coalesced(a[ia].clone());
            ia += 1;
        } else {
            push_coalesced(b[ib].clone());
            ib += 1;
        }
    }
    for r in &a[ia..] {
        push_coalesced(r.clone());
    }
    for r in &b[ib..] {
        push_coalesced(r.clone());
    }
}

#[derive(Default)]
pub(super) struct Copies {
    to_raw: RawCopies,
    targets: BTreeMap<usize, Target>,
    has_direct: bool,
}

enum Target {
    Raw(Image, Runs, bool),
    Direct(Direct),
}

pub(super) struct SourceRuns<'a> {
    to_raw: &'a mut RawCopies,
    to_image: Runs,
}

impl SourceRuns<'_> {
    pub(super) fn raw(&mut self, image: &Image, range: Range<u64>) {
        self.to_raw.push(image, range);
    }

    pub(super) fn image(&mut self, range: Range<u64>) {
        self.to_image.push(range);
    }
}

struct Direct {
    src: Arc<Image>,
    dst: Image,
    copy: Box<nvn::ImageReplica>,
}

/// Sorted disjoint runs preserve the original group/direction order. Only
/// image-to-raw copies acquire Mirrored authority. Raw-to-image copies add a
/// ready image replica without changing the bytes' existing raw authority.
pub(super) struct SealedCopies {
    to_raw: RawCopies,
    to_image: Vec<Import>,
    direct: Vec<Direct>,
}

struct Import {
    image: Image,
    runs: Runs,
    repair: Option<Box<nvn::tiling::DepthRepair>>,
}

impl Copies {
    pub fn raw(&mut self, image: &Image, range: Range<u64>) {
        self.to_raw.push(image, range);
    }

    /// Stream one destination from the original pre-operation planes, then
    /// register only an actual transfer. Repeated exact destinations see the
    /// same source cut and keep the first result.
    pub fn acquire_image(
        &mut self,
        image: &Image,
        partial: bool,
        qualify: impl FnOnce(&mut SourceRuns<'_>) -> Option<(Arc<Image>, nvn::ImageReplica)>,
    ) {
        let key = Arc::as_ptr(&image.geometry) as usize;
        if self.targets.contains_key(&key) {
            return;
        }
        let mut source = SourceRuns {
            to_raw: &mut self.to_raw,
            to_image: Runs::default(),
        };
        let target = if let Some((src, copy)) = qualify(&mut source) {
            self.has_direct = true;
            Target::Direct(Direct {
                src,
                dst: image.clone(),
                copy: Box::new(copy),
            })
        } else if source.to_image.ranges.is_empty() {
            return;
        } else {
            Target::Raw(image.clone(), source.to_image, partial)
        };
        self.targets.insert(key, target);
    }

    pub fn seal(mut self, cut: &Cut<'_>) -> SealedCopies {
        if self.targets.is_empty() && self.to_raw.entries.is_empty() {
            return SealedCopies {
                direct: Vec::new(),
                to_raw: self.to_raw,
                to_image: Vec::new(),
            };
        }
        // The old bridge acquires all source images before any replica is
        // overwritten. Retain that snapshot rule if a proposed native copy's
        // source is also any destination, or its destination overlaps another
        // acquisition in this operation.
        let conflicts = self
            .has_direct
            .then(|| DirectConflicts::collect(&self.targets));
        let mut direct = Vec::new();
        let mut to_image = Vec::new();
        for target in self.targets.into_values() {
            let (image, mut runs, partial) = match target {
                Target::Raw(image, runs, partial) => (image, runs, partial),
                Target::Direct(entry) if conflicts.as_ref().unwrap().allows(&entry) => {
                    direct.push(entry);
                    continue;
                }
                Target::Direct(entry) => {
                    let ranges = &entry.dst.geometry.ranges;
                    let idx = self.to_raw.entry_index(&entry.src);
                    let raw = &mut self.to_raw.entries[idx];
                    if !raw.full {
                        if entry.src.geometry.ranges == *ranges {
                            raw.runs.ranges.clear();
                            raw.runs.ranges.extend_from_slice(ranges);
                            raw.runs.run_starts.clear();
                            raw.full = true;
                        } else {
                            for part in ranges {
                                self.to_raw.push(&entry.src, part.clone());
                            }
                        }
                    }
                    let runs = Runs {
                        ranges: ranges.clone(),
                        run_starts: Vec::new(),
                    };
                    (entry.dst, runs, false)
                }
            };
            runs.seal();
            let repair = if partial && runs.ranges != image.geometry.ranges {
                cut.depth_repair(&image, &runs.ranges)
            } else {
                None
            };
            to_image.push(Import {
                image,
                runs,
                repair,
            });
        }
        if self.to_raw.entries.len() > 1 {
            self.to_raw.entries.sort_unstable_by_key(|entry| entry.key);
        }
        for entry in &mut self.to_raw.entries {
            entry.runs.seal();
        }
        SealedCopies {
            to_raw: self.to_raw,
            to_image,
            direct,
        }
    }
}

type SubresourceKey = (u64, (u32, u32));

#[derive(Default)]
struct DirectConflicts {
    ordinary: FastHashSet<SubresourceKey>,
    whole_ordinary: FastHashSet<u64>,
    destinations: FastHashSet<SubresourceKey>,
    whole_destinations: FastHashSet<u64>,
    counts: FastHashMap<SubresourceKey, usize>,
}

impl DirectConflicts {
    fn dst_key(entry: &Direct) -> SubresourceKey {
        (
            entry.dst.surface.identity(),
            entry.dst.geometry.region.as_ref().unwrap().subresource(),
        )
    }

    fn src_key(entry: &Direct) -> SubresourceKey {
        (
            entry.src.surface.identity(),
            entry.src.geometry.region.as_ref().unwrap().subresource(),
        )
    }

    fn collect(targets: &BTreeMap<usize, Target>) -> Self {
        let mut conflicts = Self::default();
        for target in targets.values() {
            match target {
                Target::Raw(image, _, _) => {
                    let surface = image.surface.identity();
                    if let Ok(region) = &image.geometry.region {
                        let key = (surface, region.subresource());
                        conflicts.ordinary.insert(key);
                        conflicts.destinations.insert(key);
                    } else {
                        conflicts.whole_ordinary.insert(surface);
                        conflicts.whole_destinations.insert(surface);
                    }
                }
                Target::Direct(entry) => {
                    let key = Self::dst_key(entry);
                    conflicts.destinations.insert(key);
                    *conflicts.counts.entry(key).or_default() += 1;
                }
            }
        }
        conflicts
    }

    fn allows(&self, entry: &Direct) -> bool {
        let src = Self::src_key(entry);
        let dst = Self::dst_key(entry);
        !self.destinations.contains(&src)
            && !self.whole_destinations.contains(&src.0)
            && !self.ordinary.contains(&dst)
            && !self.whole_ordinary.contains(&dst.0)
            && self.counts[&dst] == 1
    }
}

impl SealedCopies {
    #[inline]
    pub(super) fn is_empty(&self) -> bool {
        self.to_raw.entries.is_empty() && self.to_image.is_empty() && self.direct.is_empty()
    }

    pub(super) fn record_diag(&self, diag: &mut super::diag::BridgeDiag) {
        diag.to_raw += self.to_raw.entries.len();
        diag.to_image += self.to_image.len();
        diag.direct += self.direct.len();
        for entry in &self.to_raw.entries {
            if let Ok(region) = &entry.image.geometry.region {
                diag.record_format(region.vk_format());
            }
        }
        for import in &self.to_image {
            if let Ok(region) = &import.image.geometry.region {
                diag.record_format(region.vk_format());
            }
        }
        for direct in &self.direct {
            if let Ok(region) = &direct.dst.geometry.region {
                diag.record_format(region.vk_format());
            }
        }
    }

    pub fn groups(&self) -> impl Iterator<Item = (&Image, &[Range<u64>], bool)> {
        self.to_raw
            .entries
            .iter()
            .map(|entry| (&entry.image, entry.runs.ranges.as_slice(), true))
            .chain(
                self.to_image
                    .iter()
                    .map(|import| (&import.image, import.runs.ranges.as_slice(), false)),
            )
            .chain(
                self.direct
                    .iter()
                    .map(|d| (&d.dst, d.dst.geometry.ranges.as_slice(), false)),
            )
    }

    pub fn append(self, index: usize, out: &mut Vec<Bridge>) -> Result<(), BootFault> {
        let to_image = out.len() + self.to_raw.entries.len();
        for (to_raw, image, runs, repair) in self
            .to_raw
            .entries
            .into_iter()
            .map(|entry| (true, entry.image, entry.runs, None))
            .chain(
                self.to_image
                    .into_iter()
                    .map(|i| (false, i.image, i.runs, i.repair)),
            )
        {
            if let Err(reason) = &image.geometry.region {
                return Err(unsupported("NVN GPU image alias", reason));
            }
            let mask = match repair {
                Some(plan) => BridgeMask::Repair(plan),
                None => {
                    let mut mask = runs.ranges;
                    relative(&mut mask, image.geometry.backing.address());
                    BridgeMask::Exact(mask)
                }
            };
            out.push(Bridge {
                index,
                image,
                mask,
                to_raw,
                replica: None,
            });
        }
        // Raw acquisitions share one original operation cut. Preserve each
        // destination's operation order while grouping subresources.
        out[to_image..].sort_by_key(|b| {
            (
                b.image.surface.identity(),
                b.image.geometry.region.as_ref().unwrap().subresource(),
            )
        });
        out.extend(self.direct.into_iter().map(|d| Bridge {
            index,
            image: d.dst,
            mask: BridgeMask::Exact(Vec::new()),
            to_raw: false,
            replica: Some(d.copy),
        }));
        Ok(())
    }
}

impl Cut<'_> {
    fn depth_repair(
        &self,
        image: &Image,
        required: &[Range<u64>],
    ) -> Option<Box<nvn::tiling::DepthRepair>> {
        let geometry = &image.geometry;
        let region = geometry.region.as_ref().ok()?;
        if !region.supports_alias_repair() {
            return None;
        }
        let base = geometry.backing.address();
        let mut mask = required.to_vec();
        relative(&mut mask, base);
        region
            .plan_depth_repair(&geometry.backing, &image.surface, mask, |window| {
                // The full native window borrows the original physical rows.
                // A narrowed window queries only its actual texels.
                let physical;
                let ranges = if std::ptr::eq(window, region.ranges()) {
                    &geometry.ranges
                } else {
                    physical = window
                        .iter()
                        .map(|r| base + r.start..base + r.end)
                        .collect::<Vec<_>>();
                    &physical
                };
                let mut available = Runs::default();
                let mut req_cursor = 0usize;
                self.accepted.current.visible_ranges(
                    &self.state.pending.current,
                    ranges,
                    |part, owner| match owner {
                        // An image-backed byte is usable only when the original
                        // required acquisition already nominated its export.
                        // Same-surface images and authority holes contribute none.
                        OwnerPlane::Image(_) => {
                            while req_cursor < required.len()
                                && required[req_cursor].end <= part.start
                            {
                                req_cursor += 1;
                            }
                            for r in required[req_cursor..]
                                .iter()
                                .take_while(|r| r.start < part.end)
                            {
                                available.push(
                                    r.start.max(part.start) - base..r.end.min(part.end) - base,
                                );
                            }
                        }
                        OwnerPlane::Raw | OwnerPlane::CpuSeed | OwnerPlane::Mirrored(_) => {
                            available.push(part.start - base..part.end - base);
                        }
                    },
                );
                available.ranges
            })
            .map(Box::new)
    }
}

fn relative(mask: &mut [Range<u64>], base: u64) {
    for range in mask {
        range.start -= base;
        range.end -= base;
    }
}
