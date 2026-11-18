//! Pages whose original bytes still need their first pre-write copy.
use super::{GenerationMapping, PAGE_SIZE};
use std::collections::BTreeMap;

#[derive(Debug, Default)]
pub(super) struct PendingPages(BTreeMap<u64, u64>);

impl PendingPages {
    pub(super) fn new(mappings: &[GenerationMapping]) -> Self {
        let mut ranges: Vec<_> = mappings
            .iter()
            .flat_map(|mapping| &mapping.ranges)
            .map(|&(lo, hi)| {
                let end = hi
                    .checked_add(PAGE_SIZE - 1)
                    .expect("capture already validated rounded page bounds");
                (lo & !(PAGE_SIZE - 1), end & !(PAGE_SIZE - 1))
            })
            .collect();
        ranges.sort_unstable();
        let mut result = Self::default();
        for (lo, hi) in ranges {
            if let Some((&start, &end)) = result.0.last_key_value()
                && lo <= end
            {
                result.0.insert(start, end.max(hi));
            } else {
                result.0.insert(lo, hi);
            }
        }
        result
    }

    pub(super) fn metadata_bytes(&self) -> usize {
        self.0.len() * 128
    }

    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn intersections(&self, start: u64, end: u64) -> Vec<(u64, u64)> {
        if start >= end {
            return Vec::new();
        }
        let first = self
            .0
            .range(..=start)
            .next_back()
            .filter(|(_, hi)| **hi > start)
            .map_or(start, |(&lo, _)| lo);
        self.0
            .range(first..end)
            .map(|(&lo, &hi)| (lo.max(start), hi.min(end)))
            .collect()
    }

    /// The saved-page owner and this index are changed under the same mutex.
    /// Removing a page never discards its saved bytes or widens capture scope.
    pub(super) fn saved(&mut self, page: u64) {
        let Some((&start, &end)) = self.0.range(..=page).next_back() else {
            return;
        };
        if page >= end {
            return;
        }
        self.0.remove(&start);
        if start < page {
            self.0.insert(start, page);
        }
        if page + PAGE_SIZE < end {
            self.0.insert(page + PAGE_SIZE, end);
        }
    }
}
