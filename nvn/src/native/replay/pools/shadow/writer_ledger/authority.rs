//! Byte ownership, maintained at writer transitions. Original tickets stay
//! in the ledger for operations that actually consume or split a producer.
//! Overlapping writers count independently: retiring one cannot open a hole
//! still occupied by another, including a newer open write over a sealed one.
use super::super::coverage::Ranges;
use super::*;
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Counts([usize; 4]);

#[derive(Default)]
pub(in super::super) struct Authority {
    // Piecewise-constant multiplicities. No row at a byte means inherit the
    // preceding boundary; the empty prefix and final tail have zero owners.
    changes: BTreeMap<usize, Counts>,
    projection: [Ranges; 4],
}
#[derive(Clone, Copy)]
pub(in super::super) enum Plane {
    Owned,
    Live,
    Protected,
    Frozen,
}
use Plane::*;

fn mask(writer: &Writer) -> u8 {
    (1 << Owned as u8)
        | (if writer.publication.is_none() {
            1 << Live as u8
        } else {
            1 << Frozen as u8
        })
        | (if writer.sealed || writer.submitted {
            1 << Protected as u8
        } else {
            0
        })
}

impl Authority {
    pub(in super::super) fn ranges(&self, p: Plane) -> &Ranges {
        &self.projection[p as usize]
    }

    pub(super) fn insert(&mut self, w: &Writer) {
        self.update(&w.range, 0, mask(w));
    }
    pub(super) fn remove(&mut self, w: &Writer) {
        self.update(&w.range, mask(w), 0);
    }
    pub(super) fn seal(&mut self, w: &Writer) {
        if !w.sealed && !w.submitted {
            self.update(&w.range, 0, 1 << Protected as u8);
        }
    }
    pub(super) fn freeze(&mut self, w: &Writer) {
        self.update(&w.range, 1 << Live as u8, 1 << Frozen as u8);
    }

    fn cut(&mut self, at: usize) {
        if !self.changes.contains_key(&at) {
            let value = self
                .changes
                .range(..at)
                .next_back()
                .map_or(Counts::default(), |(_, v)| *v);
            self.changes.insert(at, value);
        }
    }
    fn join(&mut self, at: usize) {
        let Some(&v) = self.changes.get(&at) else {
            return;
        };
        if self
            .changes
            .range(..at)
            .next_back()
            .map_or(Counts::default(), |(_, prev)| *prev)
            == v
        {
            self.changes.remove(&at);
        }
    }

    fn update(&mut self, r: &Range<usize>, old: u8, new: u8) {
        if r.is_empty() || old == new {
            return;
        }
        self.cut(r.start);
        self.cut(r.end);
        // Every interior boundary receives the same vector delta. Distinct
        // neighbouring count vectors remain distinct except at the two ends.
        let mut it = self.changes.range_mut(r.clone()).peekable();
        while let Some((&lo, counts)) = it.next() {
            let hi = it.peek().map_or(r.end, |(hi, _)| **hi);
            let mut changed = old ^ new;
            while changed != 0 {
                let i = changed.trailing_zeros() as usize;
                changed &= changed - 1;
                let count = &mut counts.0[i];
                if new & (1 << i) != 0 {
                    if *count == 0 {
                        self.projection[i].insert(lo..hi);
                    }
                    *count = count.checked_add(1).expect("writer multiplicity");
                } else {
                    *count = count.checked_sub(1).expect("missing writer authority");
                    if *count == 0 {
                        self.projection[i].remove(&(lo..hi));
                    }
                }
            }
        }
        self.join(r.start);
        self.join(r.end);
    }
}
