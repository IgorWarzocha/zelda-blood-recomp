//! Packet intervals retain capture order while pointer closure appends ranges.
//! Sorted augmented runs avoid rebuilding every earlier capture after each leaf.
use super::Snapshot;
use std::collections::HashMap;

struct Interval {
    start: u64,
    end: u64,
    subtree_end: u64,
    snapshot: usize,
}

#[derive(Default)]
struct Backing {
    base: Vec<Interval>,
    additions: Vec<Vec<Interval>>,
}

#[derive(Default)]
pub(super) struct Index {
    backings: HashMap<u64, Backing>,
    indexed: usize,
}

fn augment(ranges: &mut [Interval]) -> u64 {
    if ranges.is_empty() {
        return 0;
    }
    let mid = ranges.len() / 2;
    let (left, rest) = ranges.split_at_mut(mid);
    let (root, right) = rest.split_first_mut().unwrap();
    root.subtree_end = root.end.max(augment(left)).max(augment(right));
    root.subtree_end
}

fn query(ranges: &[Interval], start: u64, end: u64, visit: &mut impl FnMut(usize)) {
    if ranges.is_empty() {
        return;
    }
    let mid = ranges.len() / 2;
    let root = &ranges[mid];
    if root.subtree_end <= start {
        return;
    }
    query(&ranges[..mid], start, end, visit);
    if root.start >= end {
        return;
    }
    if root.end > start {
        visit(root.snapshot);
    }
    query(&ranges[mid + 1..], start, end, visit);
}

fn merge(left: Vec<Interval>, right: Vec<Interval>) -> Vec<Interval> {
    let mut merged = Vec::with_capacity(left.len() + right.len());
    let mut left = left.into_iter().peekable();
    let mut right = right.into_iter().peekable();
    while let (Some(a), Some(b)) = (left.peek(), right.peek()) {
        if (a.start, a.snapshot) <= (b.start, b.snapshot) {
            merged.push(left.next().unwrap());
        } else {
            merged.push(right.next().unwrap());
        }
    }
    merged.extend(left);
    merged.extend(right);
    merged
}

impl Backing {
    fn append(&mut self, interval: Interval) {
        let mut carry = vec![interval];
        let mut level = 0;
        loop {
            if level == self.additions.len() {
                self.additions.push(Vec::new());
            }
            let run = &mut self.additions[level];
            if run.is_empty() {
                augment(&mut carry);
                *run = carry;
                break;
            }
            // Level n contains either zero or 2^n additions. Each capture
            // participates in at most logarithmically many ordered merges.
            carry = merge(std::mem::take(run), carry);
            level += 1;
        }
    }

    fn retained_len(&self) -> usize {
        (self.base.capacity() + self.additions.iter().map(Vec::capacity).sum::<usize>())
            * std::mem::size_of::<Interval>()
            + self.additions.capacity() * std::mem::size_of::<Vec<Interval>>()
    }
}

fn interval(snapshot: usize, range: &Snapshot) -> Interval {
    Interval {
        start: range.offset,
        end: range.offset + range.bytes.len() as u64,
        subtree_end: 0,
        snapshot,
    }
}

impl Index {
    pub(super) fn build(snapshots: &[Snapshot]) -> Self {
        let mut index = Self::default();
        for (snapshot, range) in snapshots.iter().enumerate() {
            index
                .backings
                .entry(range.serial)
                .or_default()
                .base
                .push(interval(snapshot, range));
        }
        for backing in index.backings.values_mut() {
            backing.base.sort_unstable_by_key(|r| (r.start, r.snapshot));
            augment(&mut backing.base);
        }
        index.indexed = snapshots.len();
        index
    }

    pub(super) fn append(&mut self, snapshots: &[Snapshot]) {
        // Renewal can replace or reorder intervals and must use build().
        // Closure and historical target materialisation only append entries.
        assert!(self.indexed <= snapshots.len());
        for (snapshot, range) in snapshots.iter().enumerate().skip(self.indexed) {
            self.backings
                .entry(range.serial)
                .or_default()
                .append(interval(snapshot, range));
        }
        self.indexed = snapshots.len();
    }

    pub(super) fn overlapping(&self, serial: u64, start: u64, size: u64) -> Vec<usize> {
        let mut found = Vec::new();
        self.visit_overlapping(serial, start, size, &mut |snapshot| found.push(snapshot));
        // Input overlays retain original capture order, even where separate
        // GPU wrappers captured overlapping physical intervals.
        found.sort_unstable();
        found
    }

    /// Visit each indexed capture exactly once in interval-tree order. Callers
    /// that expose capture order must retain/sort the original snapshot indices.
    pub(super) fn visit_overlapping(
        &self,
        serial: u64,
        start: u64,
        size: u64,
        visit: &mut impl FnMut(usize),
    ) {
        if size == 0 {
            return;
        }
        if let Some(backing) = self.backings.get(&serial) {
            let end = start.saturating_add(size);
            query(&backing.base, start, end, visit);
            for run in &backing.additions {
                query(run, start, end, visit);
            }
        }
    }

    pub(super) fn retained_len(&self) -> usize {
        self.backings.capacity() * std::mem::size_of::<(u64, Backing)>()
            + self
                .backings
                .values()
                .map(Backing::retained_len)
                .sum::<usize>()
    }
}
