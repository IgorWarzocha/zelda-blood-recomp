//! Logical bytes requiring prior contents, and bytes possibly written, at list sealing.
use crate::hazards::Ranges;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BufferAccess {
    pub address: u64,
    pub size: u64,
    pub read: bool,
    pub write: bool,
}

#[derive(Default)]
pub(crate) struct Footprint {
    input: Ranges,
    writes: Ranges,
    overwritten: Ranges,
}
impl Footprint {
    pub(crate) fn use_bytes(
        &mut self,
        start: u64,
        end: u64,
        read: bool,
        write: bool,
        full_overwrite: bool,
    ) {
        if start == end {
            return;
        }
        if read {
            self.overwritten
                .gaps(start, end, |l, r| self.input.insert(l, r));
        }
        if write {
            self.writes.insert(start, end)
        }
        if full_overwrite {
            self.overwritten.insert(start, end)
        }
    }
    pub(crate) fn seal(self) -> Vec<BufferAccess> {
        let mut edges = BTreeMap::<u64, u8>::new();
        for (mask, set) in [(1, self.input), (2, self.writes)] {
            for (a, b) in set.into_iter() {
                *edges.entry(a).or_default() ^= mask;
                *edges.entry(b).or_default() ^= mask;
            }
        }
        let mut last = 0;
        let mut mask = 0u8;
        let mut spans = Vec::new();
        for (pos, delta) in edges {
            if mask != 0 {
                spans.push(BufferAccess {
                    address: last,
                    size: pos - last,
                    read: mask & 1 != 0,
                    write: mask & 2 != 0,
                })
            }
            mask ^= delta;
            last = pos;
        }
        spans
    }
}
