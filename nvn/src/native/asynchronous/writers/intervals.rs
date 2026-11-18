//! Exact pending canonical ownership, indexed without discarding epoch history.
mod tree;
use std::collections::BTreeMap;

pub(super) struct Intervals {
    epochs: BTreeMap<u64, Vec<(u64, u64)>>,
    tree: Option<tree::Tree>,
    pending: bool,
    observation: Option<Observation>,
}

#[derive(Default)]
struct Observation {
    name: &'static str,
    queries: std::cell::Cell<u64>,
    visits: std::cell::Cell<u64>,
    max_epochs: std::cell::Cell<usize>,
    fallback_queries: std::cell::Cell<u64>,
}

impl Default for Intervals {
    fn default() -> Self {
        Self {
            epochs: BTreeMap::new(),
            tree: Some(tree::Tree::default()),
            pending: false,
            observation: None,
        }
    }
}

impl Intervals {
    pub(super) fn pending(name: &'static str) -> Self {
        Self {
            epochs: BTreeMap::new(),
            tree: None,
            pending: true,
            observation: (std::env::var_os("ZELDA_WRITER_EPOCH_PROFILE").as_deref()
                == Some(std::ffi::OsStr::new("1")))
            .then(|| Observation {
                name,
                ..Observation::default()
            }),
        }
    }

    // A large or unusually long-lived epoch population retains the original
    // global index. Once promoted, keep it until empty to avoid rebuild churn.
    fn promote_if_needed(&mut self) {
        if self.tree.is_none() && self.epochs.len() > 64 {
            if let Some(stats) = &self.observation {
                eprintln!(
                    "nvn: pending writer epoch index={} promoting to AVL epochs={}",
                    stats.name,
                    self.epochs.len()
                );
            }
            let mut tree = tree::Tree::default();
            for (&epoch, ranges) in &self.epochs {
                for &(start, end) in ranges {
                    tree.insert(start, end, epoch);
                }
            }
            self.tree = Some(tree);
        }
    }

    pub(super) fn extend_ranges(&self, output: &mut Vec<(u64, u64)>) {
        output.extend(
            self.epochs
                .values()
                .flat_map(|ranges| ranges.iter().copied()),
        );
    }

    pub(super) fn begin(&mut self, epoch: u64) {
        self.epochs.entry(epoch).or_default();
        self.promote_if_needed();
    }

    pub(super) fn insert(&mut self, epoch: u64, start: u64, end: u64) -> bool {
        if start == end {
            return false;
        }
        self.epochs.entry(epoch).or_default();
        self.promote_if_needed();
        let ranges = self.epochs.get_mut(&epoch).unwrap();
        let first = ranges.partition_point(|&(_, hi)| hi < start);
        let contained = ranges
            .get(first)
            .is_some_and(|&(lo, hi)| lo <= start && end <= hi);
        if contained {
            return true;
        }
        let mut last = first;
        let mut lo = start;
        let mut hi = end;
        while let Some(&(a, b)) = ranges.get(last) {
            if a > hi {
                break;
            }
            lo = lo.min(a);
            hi = hi.max(b);
            last += 1;
        }
        // An extension with the same key can update its existing AVL node;
        // insertion refreshes every ancestor without removing or reallocating it.
        if let Some(tree) = &mut self.tree {
            if last != first + 1 || ranges[first].0 != lo {
                for &(old, _) in &ranges[first..last] {
                    tree.remove(old, epoch);
                }
            }
            tree.insert(lo, hi, epoch);
        }
        ranges.splice(first..last, [(lo, hi)]);
        false
    }

    pub(super) fn latest(
        &self,
        ranges: impl IntoIterator<Item = (u64, u64)>,
        excluded: Option<u64>,
    ) -> Option<u64> {
        if let Some(tree) = &self.tree {
            if let Some(stats) = &self.observation {
                let queries = stats.fallback_queries.get().saturating_add(1);
                stats.fallback_queries.set(queries);
                if queries >= 65536 && queries.is_power_of_two() {
                    eprintln!(
                        "nvn: pending writer epoch index={} AVL fallback queries={queries} current_epochs={}",
                        stats.name,
                        self.epochs.len()
                    );
                }
            }
            return tree.latest(ranges, excluded);
        }
        let mut best = None;
        let mut visits = 0u64;
        for (start, end) in ranges {
            if start >= end {
                continue;
            }
            for (&epoch, entries) in self.epochs.iter().rev() {
                if best.is_some_and(|best| epoch <= best) {
                    break;
                }
                if excluded == Some(epoch) {
                    continue;
                }
                visits += 1;
                let at = entries.partition_point(|&(_, hi)| hi <= start);
                if entries.get(at).is_some_and(|&(lo, _)| lo < end) {
                    best = Some(epoch);
                    break;
                }
            }
        }
        if let Some(stats) = &self.observation {
            let queries = stats.queries.get().saturating_add(1);
            stats.queries.set(queries);
            stats.visits.set(stats.visits.get().saturating_add(visits));
            stats
                .max_epochs
                .set(stats.max_epochs.get().max(self.epochs.len()));
            if queries >= 65536 && queries.is_power_of_two() {
                eprintln!(
                    "nvn: pending writer epoch index={} queries={queries} visits={} max_epochs={} current_epochs={}; AVL fallback above 64",
                    stats.name,
                    stats.visits.get(),
                    stats.max_epochs.get(),
                    self.epochs.len()
                );
            }
        }
        best
    }

    /// Return complete owner envelopes, not clipped intersections. Image
    /// publication can touch every texel in each selected retained owner.
    pub(super) fn overlapping_ranges(&self, ranges: &[(u64, u64)]) -> Vec<(u64, u64)> {
        if let Some(tree) = &self.tree {
            return tree.overlapping_ranges(ranges);
        }
        let mut result = Vec::new();
        for entries in self.epochs.values() {
            for &(start, end) in ranges {
                if start >= end {
                    continue;
                }
                let first = entries.partition_point(|&(_, hi)| hi <= start);
                result.extend(
                    entries[first..]
                        .iter()
                        .copied()
                        .take_while(|&(lo, _)| lo < end),
                );
            }
        }
        result.sort_unstable();
        result.dedup();
        result
    }

    pub(super) fn has_other_epoch(&self, excluded: Option<u64>) -> bool {
        self.epochs.len()
            > usize::from(excluded.is_some_and(|epoch| self.epochs.contains_key(&epoch)))
    }

    pub(super) fn release_through(&mut self, completed: u64) {
        // Only the canonical completion owner removes epochs, including empty
        // reservations. Recording/submission alone never retires ownership.
        while self
            .epochs
            .first_key_value()
            .is_some_and(|(&epoch, _)| epoch <= completed)
        {
            let (epoch, ranges) = self.epochs.pop_first().unwrap();
            if let Some(tree) = &mut self.tree {
                for (start, _) in ranges {
                    tree.remove(start, epoch);
                }
            }
        }
        if self.pending && self.epochs.is_empty() {
            self.tree = None;
        }
    }

    pub(super) fn release_epoch(&mut self, epoch: u64) {
        if let Some(ranges) = self.epochs.remove(&epoch) {
            if let Some(tree) = &mut self.tree {
                for (start, _) in ranges {
                    tree.remove(start, epoch);
                }
            }
        }
        if self.pending && self.epochs.is_empty() {
            self.tree = None;
        }
    }

    /// A checked CPU consumer publishes only its reserved bytes, not an epoch.
    pub(super) fn release_ranges_through(&mut self, completed: u64, cuts: &[(u64, u64)]) {
        for (&epoch, ranges) in self.epochs.range_mut(..=completed) {
            for &(lo, hi) in cuts {
                let first = ranges.partition_point(|&(_, end)| end <= lo);
                let last = ranges.partition_point(|&(start, _)| start < hi);
                if first >= last {
                    continue;
                }
                let start = ranges[first].0;
                let end = ranges[last - 1].1;
                if let Some(tree) = &mut self.tree {
                    for &(old, _) in &ranges[first..last] {
                        tree.remove(old, epoch);
                    }
                }
                let remaining = [(start, lo), (hi, end)]
                    .into_iter()
                    .filter(|&(a, b)| a < b)
                    .collect::<Vec<_>>();
                if let Some(tree) = &mut self.tree {
                    for &(start, end) in &remaining {
                        tree.insert(start, end, epoch);
                    }
                }
                ranges.splice(first..last, remaining);
            }
        }
    }
}
