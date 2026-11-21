//! Seal each operation's exact transfer footprint once for ownership and encoding.
use super::{BootFault, Bridge, Image, unsupported, writes};
use std::{collections::BTreeMap, ops::Range, sync::Arc};

type Groups = BTreeMap<usize, (Image, Vec<Range<u64>>)>;

#[derive(Default)]
pub(super) struct Copies {
    to_raw: Groups,
    to_image: Groups,
}

/// Sorted disjoint runs preserve the original group/direction order. Only
/// image-to-raw copies acquire Mirrored authority. Raw-to-image copies add a
/// ready image replica without changing the bytes' existing raw authority.
pub(super) struct SealedCopies {
    to_raw: Groups,
    to_image: Groups,
    source_ranges: usize,
}

impl Copies {
    pub fn raw(&mut self, image: &Image, range: Range<u64>) {
        group(&mut self.to_raw, image, range);
    }

    pub fn image(&mut self, image: &Image, range: Range<u64>) {
        group(&mut self.to_image, image, range);
    }

    pub fn seal(mut self) -> SealedCopies {
        let mut source_ranges = 0;
        for (_, ranges) in self.to_raw.values_mut().chain(self.to_image.values_mut()) {
            source_ranges += ranges.len();
            writes::coalesce(ranges);
        }
        SealedCopies {
            to_raw: self.to_raw,
            to_image: self.to_image,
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
    }

    pub fn append(self, index: usize, out: &mut Vec<Bridge>) -> Result<(), BootFault> {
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
