//! Seal each operation's exact transfer footprint once for ownership and encoding.
use super::{BootFault, Bridge, Image, unsupported, writes};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ops::Range,
    sync::Arc,
};

type Groups = BTreeMap<usize, (Image, Vec<Range<u64>>)>;

#[derive(Default)]
pub(super) struct Copies {
    to_raw: Groups,
    to_image: Groups,
    direct: BTreeMap<usize, Direct>,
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
    to_raw: Groups,
    to_image: Groups,
    direct: Vec<Direct>,
    source_ranges: usize,
}

impl Copies {
    pub fn is_empty(&self) -> bool {
        self.to_raw.is_empty() && self.to_image.is_empty() && self.direct.is_empty()
    }

    pub fn raw(&mut self, image: &Image, range: Range<u64>) {
        group(&mut self.to_raw, image, range);
    }

    pub fn image(&mut self, image: &Image, range: Range<u64>) {
        group(&mut self.to_image, image, range);
    }

    pub fn direct(&mut self, src: &Arc<Image>, dst: &Image, copy: nvn::ImageReplica) {
        self.direct
            .entry(Arc::as_ptr(&dst.geometry) as usize)
            .or_insert_with(|| Direct {
                src: src.clone(),
                dst: dst.clone(),
                copy: Box::new(copy),
            });
    }

    pub fn seal(mut self) -> SealedCopies {
        // The old bridge acquires all source images before any replica is
        // overwritten. Retain that snapshot rule if a proposed native copy's
        // source is also any destination, or its destination overlaps another
        // acquisition in this operation.
        let mut direct = Vec::with_capacity(self.direct.len());
        if !self.direct.is_empty() {
            let ordinary = self
                .to_image
                .values()
                .map(|(image, _)| image.surface.identity())
                .collect::<HashSet<_>>();
            let mut destinations = ordinary.clone();
            let key = |entry: &Direct| {
                (
                    entry.dst.surface.identity(),
                    entry.dst.geometry.region.as_ref().unwrap().subresource(),
                )
            };
            let mut counts = HashMap::new();
            for entry in self.direct.values() {
                let where_ = key(entry);
                destinations.insert(where_.0);
                *counts.entry(where_).or_insert(0usize) += 1;
            }
            for entry in std::mem::take(&mut self.direct).into_values() {
                let where_ = key(&entry);
                if destinations.contains(&entry.src.surface.identity())
                    || ordinary.contains(&where_.0)
                    || counts[&where_] != 1
                {
                    for part in &entry.dst.geometry.ranges {
                        self.raw(&entry.src, part.clone());
                        self.image(&entry.dst, part.clone());
                    }
                } else {
                    direct.push(entry);
                }
            }
        }
        let mut source_ranges = 0;
        for (_, ranges) in self.to_raw.values_mut().chain(self.to_image.values_mut()) {
            source_ranges += ranges.len();
            writes::coalesce(ranges);
        }
        SealedCopies {
            to_raw: self.to_raw,
            to_image: self.to_image,
            direct,
            source_ranges,
        }
    }
}

impl SealedCopies {
    pub fn source_ranges(&self) -> usize {
        self.source_ranges
    }

    pub fn raw_ranges(&self) -> impl Iterator<Item = &Range<u64>> {
        self.to_raw.values().flat_map(|(_, ranges)| ranges)
    }

    pub fn groups(&self) -> impl Iterator<Item = (&Image, &[Range<u64>], bool)> {
        self.to_raw
            .values()
            .map(|(image, ranges)| (image, ranges.as_slice(), true))
            .chain(
                self.to_image
                    .values()
                    .map(|(image, ranges)| (image, ranges.as_slice(), false)),
            )
            .chain(
                self.direct
                    .iter()
                    .map(|d| (&d.dst, d.dst.geometry.ranges.as_slice(), false)),
            )
    }

    pub fn append(self, index: nvn::AliasPosition, out: &mut Vec<Bridge>) -> Result<(), BootFault> {
        for (direction, groups) in [(true, self.to_raw), (false, self.to_image)] {
            let start = out.len();
            for (_, (image, ranges)) in groups {
                if let Err(reason) = &image.geometry.region {
                    return Err(unsupported("NVN GPU image alias", reason));
                }
                let base = image.geometry.backing.address();
                let mask = ranges
                    .into_iter()
                    .map(|range| range.start - base..range.end - base)
                    .collect();
                out.push(Bridge {
                    index,
                    image,
                    mask,
                    to_raw: direction,
                    replica: None,
                });
            }
            // Raw acquisitions share one original operation cut. Preserve
            // each destination's operation order while grouping subresources.
            if !direction {
                out[start..].sort_by_key(|b| {
                    (
                        b.image.surface.identity(),
                        b.image.geometry.region.as_ref().unwrap().subresource(),
                    )
                });
            }
        }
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

fn group(groups: &mut Groups, image: &Image, part: Range<u64>) {
    groups
        .entry(Arc::as_ptr(&image.geometry) as usize)
        .or_insert_with(|| (image.clone(), Vec::new()))
        .1
        .push(part);
}
