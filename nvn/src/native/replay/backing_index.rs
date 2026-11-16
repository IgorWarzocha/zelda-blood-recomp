//! Physical and CPU aliases share one owner registry. Prefix maxima retain
//! nested intervals; inspecting only neighbouring starts would miss aliases.
use crate::native::virtual_pool::Span;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy)]
struct Interval {
    start: u64,
    end: u64,
    owner: u64,
    prefix_end: u64,
}

#[derive(Default)]
struct Ranges(Vec<Interval>);

impl Ranges {
    fn insert(&mut self, owner: u64, start: u64, size: u64) {
        let at = self
            .0
            .partition_point(|r| (r.start, r.owner) < (start, owner));
        self.0.insert(
            at,
            Interval {
                start,
                end: start.saturating_add(size),
                owner,
                prefix_end: 0,
            },
        );
        self.rebuild(at);
    }
    fn remove(&mut self, owner: u64, start: u64) {
        let at = self
            .0
            .partition_point(|r| (r.start, r.owner) < (start, owner));
        assert!(
            self.0
                .get(at)
                .is_some_and(|r| r.owner == owner && r.start == start)
        );
        self.0.remove(at);
        self.rebuild(at);
    }
    fn rebuild(&mut self, at: usize) {
        let mut end = at.checked_sub(1).map_or(0, |i| self.0[i].prefix_end);
        for r in &mut self.0[at..] {
            end = end.max(r.end);
            r.prefix_end = end;
        }
    }
    fn try_visit<E>(
        &self,
        start: u64,
        size: u64,
        mut visit: impl FnMut(u64) -> Result<(), E>,
    ) -> Result<(), E> {
        if size == 0 {
            return Ok(());
        }
        let end = start.saturating_add(size);
        let mut at = self.0.partition_point(|r| r.start < end);
        while at != 0 {
            at -= 1;
            let r = &self.0[at];
            if r.prefix_end <= start {
                break;
            }
            if start < r.end {
                visit(r.owner)?;
            }
        }
        Ok(())
    }
    fn query(&self, start: u64, size: u64, owners: &mut HashSet<u64>) {
        let result = self.try_visit(start, size, |owner| {
            owners.insert(owner);
            Ok::<(), std::convert::Infallible>(())
        });
        match result {
            Ok(()) => {}
            Err(never) => match never {},
        }
    }
}

#[derive(Default)]
pub(super) struct BackingIndex {
    owners: HashMap<u64, Span>,
    physical: HashMap<u64, Ranges>,
    exact_physical: HashMap<(u64, u64, u64), HashSet<u64>>,
    cpu: Ranges,
}

impl BackingIndex {
    pub(super) fn insert(&mut self, owner: u64, span: Span) {
        self.remove(&owner);
        self.physical
            .entry(span.serial)
            .or_default()
            .insert(owner, span.offset, span.size);
        self.exact_physical
            .entry((span.serial, span.offset, span.size))
            .or_default()
            .insert(owner);
        if let Some(address) = span.cpu_address {
            self.cpu.insert(owner, address, span.size);
        }
        self.owners.insert(owner, span);
    }
    pub(super) fn remove(&mut self, owner: &u64) {
        let Some(span) = self.owners.remove(owner) else {
            return;
        };
        let ranges = self.physical.get_mut(&span.serial).unwrap();
        ranges.remove(*owner, span.offset);
        if ranges.0.is_empty() {
            self.physical.remove(&span.serial);
        }
        let key = (span.serial, span.offset, span.size);
        let exact = self.exact_physical.get_mut(&key).unwrap();
        assert!(exact.remove(owner));
        if exact.is_empty() {
            self.exact_physical.remove(&key);
        }
        if let Some(address) = span.cpu_address {
            self.cpu.remove(*owner, address);
        }
    }
    pub(super) fn iter(&self) -> impl Iterator<Item = &u64> {
        self.owners.keys()
    }
    pub(super) fn exact_physical(&self, span: Span) -> impl Iterator<Item = u64> + '_ {
        self.exact_physical
            .get(&(span.serial, span.offset, span.size))
            .into_iter()
            .flat_map(|owners| owners.iter().copied())
    }
    // This fresh visitor retains the same prefix-maximum overlap predicate.
    // Each owner has one CPU interval; no temporary deduplication is needed
    // when the caller deliberately queries only this one index and one span.
    pub(super) fn try_visit_cpu<E>(
        &self,
        address: u64,
        size: u64,
        visit: impl FnMut(u64) -> Result<(), E>,
    ) -> Result<(), E> {
        self.cpu.try_visit(address, size, visit)
    }

    pub(super) fn overlapping_cpu(&self, ranges: &[(u64, u64)]) -> Vec<u64> {
        let mut owners = HashSet::new();
        for &(address, size) in ranges {
            self.cpu.query(address, size, &mut owners);
        }
        owners.into_iter().collect()
    }
    pub(super) fn overlapping(&self, spans: &[Span]) -> Vec<u64> {
        let mut owners = HashSet::new();
        for span in spans {
            if let Some(ranges) = self.physical.get(&span.serial) {
                ranges.query(span.offset, span.size, &mut owners);
            }
            if let Some(address) = span.cpu_address {
                self.cpu.query(address, span.size, &mut owners);
            }
        }
        owners.into_iter().collect()
    }
}
