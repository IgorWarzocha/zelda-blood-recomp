//! Unclaimed copy metadata, indexed without changing publication ownership.
use super::{Error, Range, Seed, SeedAuthority};
use crate::native::asynchronous::CapturedInputPart;
use std::collections::BTreeMap;
use std::sync::Arc;

type Layer = BTreeMap<usize, Seed>;

#[derive(Default)]
pub(super) struct Seeds {
    images: Layer,
    queued: Layer,
}

impl Seeds {
    pub(super) fn is_empty(&self) -> bool {
        self.images.is_empty() && self.queued.is_empty()
    }

    // Image inheritance removes every prior overlap. Later CPU copies retain
    // that original canonical witness but overlay its GPU comparison. Thus
    // each layer is disjoint and only image-before-queued overlap can exist.
    pub(super) fn iter(&self) -> impl Iterator<Item = &Seed> {
        self.images.values().chain(self.queued.values())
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
        let unclaimed = |_: &usize, seed: &mut Seed| {
            let at = occupied.partition_point(|r| r.end <= seed.range.start);
            !occupied.get(at).is_some_and(|r| r.start < seed.range.end)
        };
        let mut ready: Vec<_> = self
            .images
            .extract_if(.., unclaimed)
            .map(|(_, seed)| seed)
            .collect();
        ready.extend(self.queued.extract_if(.., unclaimed).map(|(_, seed)| seed));
        ready
    }

    pub(super) fn covers(
        &self,
        range: &Range<usize>,
        part: &CapturedInputPart,
        input_generation: u64,
        write_generation: u64,
    ) -> bool {
        if range.is_empty() {
            return true;
        }
        let first = self
            .queued
            .range(..=range.start)
            .next_back()
            .filter(|(_, seed)| seed.range.end > range.start)
            .map_or(range.start, |(&start, _)| start);
        let mut at = range.start;
        for seed in self.queued.range(first..range.end).map(|(_, seed)| seed) {
            if seed.range.start > at
                || seed.input_generation != input_generation
                || seed.write_generation != write_generation
                || !Arc::ptr_eq(&seed.bytes, &part.bytes)
                || seed.offset.checked_add(at - seed.range.start)
                    != part.offset.checked_add(at - range.start)
            {
                return false;
            }
            at = seed.range.end.min(range.end);
            if at == range.end {
                return true;
            }
        }
        false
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
