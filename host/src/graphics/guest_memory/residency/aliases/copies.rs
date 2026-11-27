//! Seal each operation's exact transfer footprint once for ownership and encoding.
use super::{BootFault, Bridge, Image, unsupported, writes};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ops::Range,
    sync::Arc,
};

type RawCopies = BTreeMap<usize, (Image, Runs)>;

/// Plane cursors already visit each destination's bytes in order. Fold
/// adjacent authority fragments at that boundary instead of sorting a second
/// copy of every source row. Independent raw readers may arrive out of order.
#[derive(Default)]
struct Runs {
    ranges: Vec<Range<u64>>,
    seen: usize,
    unordered: bool,
}

impl Runs {
    fn push(&mut self, part: Range<u64>, measure: bool) {
        if measure {
            self.seen += 1;
        }
        if let Some(last) = self.ranges.last_mut() {
            if part.start < last.start {
                self.unordered = true;
            } else if part.start <= last.end {
                last.end = last.end.max(part.end);
                return;
            }
        }
        self.ranges.push(part);
    }

    fn seal(&mut self) {
        if self.unordered {
            writes::coalesce(&mut self.ranges);
        }
    }
}

#[derive(Default)]
pub(super) struct Copies {
    to_raw: RawCopies,
    targets: BTreeMap<usize, Target>,
    has_direct: bool,
    target_reuses: usize,
    measure: bool,
}

enum Target {
    NoCopy,
    Raw(Image, Runs),
    Direct(Direct),
}

pub(super) struct SourceRuns<'a> {
    to_raw: &'a mut RawCopies,
    to_image: Runs,
    measure: bool,
}

impl SourceRuns<'_> {
    pub(super) fn raw(&mut self, image: &Image, range: Range<u64>) {
        raw_group(self.to_raw, image).push(range, self.measure);
    }

    pub(super) fn image(&mut self, range: Range<u64>) {
        self.to_image.push(range, self.measure);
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
    to_image: Vec<(Image, Runs)>,
    direct: Vec<Direct>,
    source_ranges: usize,
    stored_ranges: usize,
    target_reuses: usize,
}

impl Copies {
    pub fn new(measure: bool) -> Self {
        Self {
            measure,
            ..Self::default()
        }
    }

    pub fn raw(&mut self, image: &Image, range: Range<u64>) {
        raw_group(&mut self.to_raw, image).push(range, self.measure);
    }

    /// Every read of this exact geometry sees the same pre-operation plane.
    /// Own its acquisition here, including the positive no-copy result.
    pub fn acquire_image(
        &mut self,
        image: &Image,
        qualify: impl FnOnce(&mut SourceRuns<'_>) -> Option<(Arc<Image>, nvn::ImageReplica)>,
    ) {
        let std::collections::btree_map::Entry::Vacant(slot) =
            self.targets.entry(Arc::as_ptr(&image.geometry) as usize)
        else {
            if self.measure {
                self.target_reuses += 1;
            }
            return;
        };
        let mut source = SourceRuns {
            to_raw: &mut self.to_raw,
            to_image: Runs::default(),
            measure: self.measure,
        };
        let target = if let Some((src, copy)) = qualify(&mut source) {
            self.has_direct = true;
            Target::Direct(Direct {
                src,
                dst: image.clone(),
                copy: Box::new(copy),
            })
        } else if source.to_image.ranges.is_empty() {
            Target::NoCopy
        } else {
            Target::Raw(image.clone(), source.to_image)
        };
        slot.insert(target);
    }

    pub fn seal(mut self) -> SealedCopies {
        // The old bridge acquires all source images before any replica is
        // overwritten. Retain that snapshot rule if a proposed native copy's
        // source is also any destination, or its destination overlaps another
        // acquisition in this operation.
        let conflicts = self
            .has_direct
            .then(|| DirectConflicts::collect(&self.targets));
        let mut direct = Vec::new();
        let mut to_image = Vec::new();
        let mut source_ranges = 0;
        let mut stored_ranges = 0;
        for target in self.targets.into_values() {
            let (image, mut runs) = match target {
                Target::NoCopy => continue,
                Target::Raw(image, runs) => (image, runs),
                Target::Direct(entry) if conflicts.as_ref().unwrap().allows(&entry) => {
                    direct.push(entry);
                    continue;
                }
                Target::Direct(entry) => {
                    let ranges = &entry.dst.geometry.ranges;
                    let raw = raw_group(&mut self.to_raw, &entry.src);
                    let mut runs = Runs::default();
                    for part in ranges {
                        raw.push(part.clone(), self.measure);
                        runs.push(part.clone(), self.measure);
                    }
                    (entry.dst, runs)
                }
            };
            if self.measure {
                source_ranges += runs.seen;
                stored_ranges += runs.ranges.len();
            }
            runs.seal();
            to_image.push((image, runs));
        }
        for (_, runs) in self.to_raw.values_mut() {
            if self.measure {
                source_ranges += runs.seen;
                stored_ranges += runs.ranges.len();
            }
            runs.seal();
        }
        SealedCopies {
            to_raw: self.to_raw,
            to_image,
            direct,
            source_ranges,
            stored_ranges,
            target_reuses: self.target_reuses,
        }
    }
}

#[derive(Default)]
struct DirectConflicts {
    ordinary: HashSet<u64>,
    destinations: HashSet<u64>,
    counts: HashMap<(u64, (u32, u32)), usize>,
}

impl DirectConflicts {
    fn key(entry: &Direct) -> (u64, (u32, u32)) {
        (
            entry.dst.surface.identity(),
            entry.dst.geometry.region.as_ref().unwrap().subresource(),
        )
    }

    fn collect(targets: &BTreeMap<usize, Target>) -> Self {
        let mut conflicts = Self::default();
        for target in targets.values() {
            match target {
                Target::Raw(image, _) => {
                    conflicts.ordinary.insert(image.surface.identity());
                    conflicts.destinations.insert(image.surface.identity());
                }
                Target::Direct(entry) => {
                    let key = Self::key(entry);
                    conflicts.destinations.insert(key.0);
                    *conflicts.counts.entry(key).or_default() += 1;
                }
                Target::NoCopy => (),
            }
        }
        conflicts
    }

    fn allows(&self, entry: &Direct) -> bool {
        let key = Self::key(entry);
        !self.destinations.contains(&entry.src.surface.identity())
            && !self.ordinary.contains(&key.0)
            && self.counts[&key] == 1
    }
}

impl SealedCopies {
    pub fn measured_ranges(&self) -> [usize; 3] {
        [self.source_ranges, self.stored_ranges, self.target_reuses]
    }

    pub fn raw_ranges(&self) -> impl Iterator<Item = &Range<u64>> {
        self.to_raw.values().flat_map(|(_, runs)| &runs.ranges)
    }

    pub fn groups(&self) -> impl Iterator<Item = (&Image, &[Range<u64>], bool)> {
        self.to_raw
            .values()
            .map(|(image, runs)| (image, runs.ranges.as_slice(), true))
            .chain(
                self.to_image
                    .iter()
                    .map(|(image, runs)| (image, runs.ranges.as_slice(), false)),
            )
            .chain(
                self.direct
                    .iter()
                    .map(|d| (&d.dst, d.dst.geometry.ranges.as_slice(), false)),
            )
    }

    pub fn append(self, index: usize, out: &mut Vec<Bridge>) -> Result<(), BootFault> {
        let to_image = out.len() + self.to_raw.len();
        for (to_raw, (image, runs)) in self
            .to_raw
            .into_values()
            .map(|group| (true, group))
            .chain(self.to_image.into_iter().map(|group| (false, group)))
        {
            if let Err(reason) = &image.geometry.region {
                return Err(unsupported("NVN GPU image alias", reason));
            }
            let base = image.geometry.backing.address();
            let mut mask = runs.ranges;
            for range in &mut mask {
                range.start -= base;
                range.end -= base;
            }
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
            mask: Vec::new(),
            to_raw: false,
            replica: Some(d.copy),
        }));
        Ok(())
    }
}

fn raw_group<'a>(groups: &'a mut RawCopies, image: &Image) -> &'a mut Runs {
    &mut groups
        .entry(Arc::as_ptr(&image.geometry) as usize)
        .or_insert_with(|| (image.clone(), Runs::default()))
        .1
}
