//! Physical and CPU aliases share one owner registry. Prefix maxima retain
//! nested intervals; inspecting only neighbouring starts would miss aliases.
use crate::native::fast_map::FastMap;
use crate::native::virtual_pool::Span;

const INLINE_OWNERS: usize = 4;

/// A detached geometry result. Admission may change the registry while
/// processing it. Distinct pools/images generally fit without hashing or
/// allocating, even when seen multiple times across both coordinate spaces.
#[derive(Default)]
pub(super) struct Owners {
    inline: [u64; INLINE_OWNERS],
    len: usize,
    overflow: Option<FastMap<u64, ()>>,
}

impl Owners {
    pub(super) fn insert(&mut self, owner: u64) {
        if self.inline[..self.len].contains(&owner) {
            return;
        }
        if self.len < INLINE_OWNERS {
            self.inline[self.len] = owner;
            self.len += 1;
        } else {
            self.overflow
                .get_or_insert_with(FastMap::default)
                .insert(owner, ());
        }
    }

    pub(super) fn into_iter(self) -> impl Iterator<Item = u64> + use<> {
        self.inline
            .into_iter()
            .take(self.len)
            .chain(self.overflow.into_iter().flat_map(FastMap::into_keys))
    }
}

#[derive(Clone, Copy)]
struct Interval {
    start: u64,
    end: u64,
    owner: u64,
    prefix_end: u64,
    prefix_aliases: bool,
}

#[derive(Default)]
pub(super) struct Ranges(Vec<Interval>);

impl Ranges {
    pub(super) fn insert(&mut self, owner: u64, start: u64, size: u64) {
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
                prefix_aliases: false,
            },
        );
        self.rebuild(at);
    }
    pub(super) fn remove(&mut self, owner: u64, start: u64) {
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
        let before = at.checked_sub(1).map(|i| self.0[i]);
        let mut end = before.map_or(0, |r| r.prefix_end);
        let mut aliases = before.is_some_and(|r| r.prefix_aliases);
        for r in &mut self.0[at..] {
            aliases |= r.start < end;
            end = end.max(r.end);
            r.prefix_end = end;
            r.prefix_aliases = aliases;
        }
    }

    pub(super) fn is_disjoint(&self) -> bool {
        self.0.last().is_none_or(|r| !r.prefix_aliases)
    }
    fn before_end(&self, start: u64, size: u64) -> &[Interval] {
        if size == 0 {
            return &[];
        }
        let end = start.saturating_add(size);
        &self.0[..self.0.partition_point(|r| r.start < end)]
    }

    fn has_overlap(&self, start: u64, size: u64) -> bool {
        self.before_end(start, size)
            .last()
            .is_some_and(|r| r.prefix_end > start)
    }

    pub(super) fn overlapping(&self, start: u64, size: u64) -> impl Iterator<Item = u64> + '_ {
        self.before_end(start, size)
            .iter()
            .rev()
            .take_while(move |r| r.prefix_end > start)
            .filter_map(move |r| (r.end > start).then_some(r.owner))
    }
}

#[derive(Default)]
pub(super) struct BackingIndex {
    owners: FastMap<u64, Span>,
    physical: FastMap<u64, Ranges>,
    exact_physical: FastMap<(u64, u64, u64), Vec<u64>>,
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
            .push(owner);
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
        exact.swap_remove(
            exact
                .iter()
                .position(|candidate| candidate == owner)
                .unwrap(),
        );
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
    pub(super) fn has_overlap(&self, spans: &[Span]) -> bool {
        spans.iter().any(|span| {
            self.physical
                .get(&span.serial)
                .is_some_and(|ranges| ranges.has_overlap(span.offset, span.size))
                || span
                    .cpu_address
                    .is_some_and(|address| self.cpu.has_overlap(address, span.size))
        })
    }

    // The predicate must be observation-only: an owner can occur in both
    // coordinate spaces, but duplicates cannot change an existential result.
    pub(super) fn any_overlap(&self, spans: &[Span], mut matches: impl FnMut(u64) -> bool) -> bool {
        spans.iter().any(|span| {
            self.physical
                .get(&span.serial)
                .is_some_and(|ranges| ranges.overlapping(span.offset, span.size).any(&mut matches))
                || span.cpu_address.is_some_and(|address| {
                    self.cpu.overlapping(address, span.size).any(&mut matches)
                })
        })
    }

    pub(super) fn overlapping(&self, spans: &[Span]) -> impl Iterator<Item = u64> + use<> {
        let mut owners = Owners::default();
        for span in spans {
            if let Some(ranges) = self.physical.get(&span.serial) {
                for owner in ranges.overlapping(span.offset, span.size) {
                    owners.insert(owner);
                }
            }
            if let Some(address) = span.cpu_address {
                for owner in self.cpu.overlapping(address, span.size) {
                    owners.insert(owner);
                }
            }
        }
        owners.into_iter()
    }
}
