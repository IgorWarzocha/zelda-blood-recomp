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
        split(layer, start, range, visit);
    }
    while let Some((&start, _)) = layer.range(range.start..range.end).next() {
        split(layer, start, range, visit);
    }
}

fn split(layer: &mut Layer, start: usize, range: &Range<usize>, visit: &mut impl FnMut(Seed)) {
    let mut seed = layer.remove(&start).expect("indexed seed identity");
    let lo = range.start.max(seed.range.start);
    let hi = range.end.min(seed.range.end);
    if seed.range.start < lo {
        layer.insert(seed.range.start, seed.slice(seed.range.start, lo));
    }
    if hi < seed.range.end {
        layer.insert(hi, seed.slice(hi, seed.range.end));
    }
    seed.offset += lo - seed.range.start;
    seed.range = lo..hi;
    visit(seed);
}
