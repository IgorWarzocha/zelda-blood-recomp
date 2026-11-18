//! Unclaimed copy metadata, indexed without changing publication ownership.
use super::{Error, Range, Seed, SeedAuthority};
use crate::native::asynchronous::CapturedInputPart;
use crate::native::range_versions::Versions;
use std::collections::BTreeMap;

type Layer = BTreeMap<usize, Seed>;

#[derive(Default)]
pub(super) struct Seeds {
    images: Layer,
    queued: Layer,
}

#[derive(Clone, Copy)]
pub(super) enum Coverage {
    Unchanged,
    DisjointWrites,
    Missing,
    InputGeneration,
    OverlappingWrite,
    Source,
    Offset,
    Compacted,
}

impl Coverage {
    pub(super) fn reusable(self) -> bool {
        matches!(
            self,
            Self::Unchanged | Self::DisjointWrites | Self::Compacted
        )
    }
}

impl Seeds {
    pub(super) fn extent(&self) -> Option<Range<usize>> {
        let extent = |layer: &Layer| {
            let (&start, _) = layer.first_key_value()?;
            Some(start..layer.last_key_value()?.1.range.end)
        };
        match (extent(&self.images), extent(&self.queued)) {
            (Some(a), Some(b)) => Some(a.start.min(b.start)..a.end.max(b.end)),
            (a, b) => a.or(b),
        }
    }

    // Image inheritance removes every prior overlap. Later CPU copies retain
    // that original canonical witness but overlay its GPU comparison. Thus
    // each layer is disjoint and only image-before-queued overlap can exist.
    pub(super) fn iter(&self) -> impl Iterator<Item = &Seed> {
        self.images.values().chain(self.queued.values())
    }

    pub(super) fn images(&self) -> impl Iterator<Item = &Seed> {
        self.images.values()
    }

    pub(super) fn queued(&self) -> impl Iterator<Item = &Seed> {
        self.queued.values()
    }

    pub(super) fn insert(&mut self, seed: Seed) -> Result<(), Error> {
        if seed.range.is_empty() {
            return Ok(());
        }
        let layer = match seed.authority {
            SeedAuthority::ImageProducer(_) => &mut self.images,
            SeedAuthority::QueuedCopy => &mut self.queued,
        };
        if layer
            .range(..seed.range.end)
            .next_back()
            .is_some_and(|(_, old)| old.range.end > seed.range.start)
        {
            return Err(Error::Argument.context("overlapping unclaimed seed layer"));
        }
        layer.insert(seed.range.start, seed);
        Ok(())
    }

    pub(super) fn remove(&mut self, cuts: &[Range<usize>], images: bool) {
        for range in cuts {
            cut(&mut self.queued, range, &mut |_| {});
            if images {
                cut(&mut self.images, range, &mut |_| {});
            }
        }
    }

    pub(super) fn take(&mut self, range: &Range<usize>) -> Vec<Seed> {
        let mut selected = Vec::new();
        cut(&mut self.images, range, &mut |seed| selected.push(seed));
        cut(&mut self.queued, range, &mut |seed| selected.push(seed));
        selected
    }

    pub(super) fn take_unclaimed(&mut self, occupied: &[Range<usize>]) -> Vec<Seed> {
        let mut ready = Vec::new();
        // Apply original image witnesses before any queued CPU overlays.
        take_unclaimed(&mut self.images, occupied, &mut ready);
        take_unclaimed(&mut self.queued, occupied, &mut ready);
        ready
    }

    pub(super) fn covers(
        &self,
        range: &Range<usize>,
        part: &CapturedInputPart,
        input_generation: u64,
        write_generation: u64,
        write_versions: &Versions,
    ) -> Result<Coverage, Error> {
        if range.is_empty() {
            return Ok(Coverage::Unchanged);
        }
        let first = self
            .queued
            .range(..=range.start)
            .next_back()
            .filter(|(_, seed)| seed.range.end > range.start)
            .map_or(range.start, |(&start, _)| start);
        let mut at = range.start;
        let mut disjoint_writes = false;
        for seed in self.queued.range(first..range.end).map(|(_, seed)| seed) {
            if seed.range.start > at {
                return Ok(Coverage::Missing);
            }
            if seed.input_generation != input_generation {
                return Ok(Coverage::InputGeneration);
            }
            let end = seed.range.end.min(range.end);
            if seed.write_generation != write_generation {
                // A different resource in this backing can advance the clock.
                // Only the currently covered seed slice matters, but every
                // intervening overlapping write must survive writer retirement.
                if seed.write_generation > write_generation
                    || write_versions.version(at as u64, (end - at) as u64)? > seed.write_generation
                {
                    return Ok(Coverage::OverlappingWrite);
                }
                disjoint_writes = true;
            }
            if !seed.bytes.same_flat(&part.bytes) {
                return Ok(Coverage::Source);
            }
            if seed.offset.checked_add(at - seed.range.start)
                != part.offset.checked_add(at - range.start)
            {
                return Ok(Coverage::Offset);
            }
            at = end;
            if at == range.end {
                return Ok(if disjoint_writes {
                    Coverage::DisjointWrites
                } else {
                    Coverage::Unchanged
                });
            }
        }
        Ok(Coverage::Missing)
    }
}

fn take_unclaimed(layer: &mut Layer, occupied: &[Range<usize>], ready: &mut Vec<Seed>) {
    let Some((&start, _)) = layer.first_key_value() else {
        return;
    };
    let end = layer.last_key_value().unwrap().1.range.end;
    let first = occupied.partition_point(|r| r.end <= start);
    let past = occupied.partition_point(|r| r.start < end);
    let occupied = &occupied[first..past];
    if occupied.is_empty() {
        ready.extend(std::mem::take(layer).into_values());
    } else if occupied.len() <= layer.len() / 8 {
        // For dense layers, seek into the free gaps instead of traversing
        // every blocked BTree entry. A seed straddling either edge stays whole.
        let mut lo = start;
        for cut in occupied {
            if lo < cut.start {
                ready.extend(
                    layer
                        .extract_if(lo..cut.start, |_, seed| seed.range.end <= cut.start)
                        .map(|(_, seed)| seed),
                );
            }
            lo = cut.end;
        }
        if lo < end {
            ready.extend(layer.extract_if(lo..end, |_, _| true).map(|(_, seed)| seed));
        }
    } else {
        // Few seeds or many occupied runs: walk just the seed keys and seek
        // their next potential writer, rather than all the free gaps.
        ready.extend(
            layer
                .extract_if(.., |_, seed| {
                    let at = occupied.partition_point(|r| r.end <= seed.range.start);
                    !occupied.get(at).is_some_and(|r| r.start < seed.range.end)
                })
                .map(|(_, seed)| seed),
        );
    }
}

// Visit only intersecting seeds; disjoint payloads never move or clone. Splits
// retain the original authority, byte offset and generation. The two layers
// are independently disjoint, so only one predecessor can cross the start.
fn cut(layer: &mut Layer, range: &Range<usize>, visit: &mut impl FnMut(Seed)) {
    if range.is_empty() {
        return;
    }
    let previous = layer
        .range(..range.start)
        .next_back()
        .filter(|(_, seed)| seed.range.end > range.start)
        .map(|(&start, _)| start);
    if let Some(start) = previous {
        cut_predecessor(layer, start, range, visit);
    }
    // The layers are disjoint: only the last extracted seed can have a right
    // tail. Keep one BTree cursor rather than re-searching and removing every
    // intersecting key separately. Prefix/tail retain their original authority.
    let mut tail = None;
    let mut extracted = 0;
    for (_, mut seed) in layer.extract_if(range.start..range.end, |_, _| true) {
        if seed.range.end > range.end {
            tail = Some(seed.slice(range.end, seed.range.end));
            seed.range.end = range.end;
        }
        visit(seed);
        extracted += 1;
    }
    if let Some(seed) = tail {
        layer.insert(seed.range.start, seed);
    }
    if extracted > 1 {
        static REPORTED: std::sync::Once = std::sync::Once::new();
        REPORTED.call_once(|| eprintln!("nvn: intersecting input seeds drained by one ordered cursor; original split offsets, generations and publication authority retained"));
    }
}

fn cut_predecessor(
    layer: &mut Layer,
    start: usize,
    range: &Range<usize>,
    visit: &mut impl FnMut(Seed),
) {
    let seed = layer.get_mut(&start).expect("indexed seed identity");
    let hi = range.end.min(seed.range.end);
    let selected = seed.slice(range.start, hi);
    let tail = (hi < seed.range.end).then(|| seed.slice(hi, seed.range.end));
    // This key precedes the cut, so its left fragment always survives. Shorten
    // it in place instead of deleting and rebuilding the same BTree entry.
    seed.range.end = range.start;
    if let Some(seed) = tail {
        layer.insert(seed.range.start, seed);
    }
    visit(selected);
}
