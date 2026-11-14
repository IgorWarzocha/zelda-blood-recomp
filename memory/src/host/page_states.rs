//! Authoritative permission runs within one owned reservation.
use super::{ST_READ, ST_RW};
use std::{collections::BTreeMap, ops::Bound};

pub(super) struct PageStates {
    pages: usize,
    runs: BTreeMap<usize, u8>,
}

impl PageStates {
    pub(super) fn new(pages: usize, state: u8) -> Self {
        assert!(pages != 0);
        Self {
            pages,
            runs: BTreeMap::from([(0, state)]),
        }
    }

    /// Change exactly these pages after the corresponding host operation has
    /// succeeded. Adjacent equal runs merge, including both edge fragments.
    pub(super) fn set(&mut self, first: usize, count: usize, state: u8) {
        let end = first.checked_add(count).expect("permission span overflow");
        assert!(count != 0 && end <= self.pages);
        let after = (end < self.pages).then(|| self.at(end));
        let before = self.runs.range(..first).next_back().map(|(_, &s)| s);
        let removed: Vec<_> = self.runs.range(first..end).map(|(&at, _)| at).collect();
        for at in removed {
            self.runs.remove(&at);
        }
        if before != Some(state) {
            self.runs.insert(first, state);
        }
        if let Some(after) = after {
            if after == state {
                self.runs.remove(&end);
            } else {
                self.runs.insert(end, after);
            }
        }
    }

    pub(super) fn allow(&self, first: usize, count: usize, write: bool) -> bool {
        let Some(end) = first.checked_add(count).filter(|&end| end <= self.pages) else {
            return false;
        };
        if count == 0 {
            return true;
        }
        let allowed = |state| state == ST_RW || (!write && state == ST_READ);
        allowed(self.at(first))
            && self
                .runs
                .range((Bound::Excluded(first), Bound::Excluded(end)))
                .all(|(_, &state)| allowed(state))
    }

    pub(super) fn run(&self, page: usize) -> (u8, usize) {
        let end = self
            .runs
            .range((Bound::Excluded(page), Bound::Unbounded))
            .next()
            .map_or(self.pages, |(&at, _)| at);
        (self.at(page), end)
    }

    fn at(&self, page: usize) -> u8 {
        assert!(page < self.pages);
        *self
            .runs
            .range(..=page)
            .next_back()
            .expect("initial permission run")
            .1
    }
}
