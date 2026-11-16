//! Authoritative permission runs within one owned reservation.
use super::{ST_READ, ST_RW};
use std::{collections::BTreeMap, ops::Bound};

pub(super) struct PageStates {
    pages: usize,
    runs: Runs,
}

enum Runs {
    Uniform(u8),
    Split(BTreeMap<usize, u8>),
}

impl PageStates {
    pub(super) fn new(pages: usize, state: u8) -> Self {
        assert!(pages != 0);
        Self {
            pages,
            runs: Runs::Uniform(state),
        }
    }

    /// Change exactly these pages after the corresponding host operation has
    /// succeeded. Adjacent equal runs merge, including both edge fragments.
    pub(super) fn set(&mut self, first: usize, count: usize, state: u8) {
        let end = first.checked_add(count).expect("permission span overflow");
        assert!(count != 0 && end <= self.pages);
        if first == 0 && end == self.pages {
            self.runs = Runs::Uniform(state);
            return;
        }
        match &mut self.runs {
            Runs::Uniform(previous) => {
                if *previous == state {
                    return;
                }
                let mut runs = BTreeMap::from([(0, *previous)]);
                runs.insert(first, state);
                if end < self.pages {
                    runs.insert(end, *previous);
                }
                self.runs = Runs::Split(runs);
            }
            Runs::Split(runs) => {
                let after = (end < self.pages).then(|| state_at(runs, end));
                let before = runs.range(..first).next_back().map(|(_, &s)| s);
                let removed: Vec<_> = runs.range(first..end).map(|(&at, _)| at).collect();
                for at in removed {
                    runs.remove(&at);
                }
                if before != Some(state) {
                    runs.insert(first, state);
                }
                if let Some(after) = after {
                    if after == state {
                        runs.remove(&end);
                    } else {
                        runs.insert(end, after);
                    }
                }
                if runs.len() == 1 {
                    let state = *runs.first_key_value().expect("initial permission run").1;
                    self.runs = Runs::Uniform(state);
                }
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
        match &self.runs {
            Runs::Uniform(state) => allowed(*state),
            Runs::Split(runs) => {
                allowed(state_at(runs, first))
                    && runs
                        .range((Bound::Excluded(first), Bound::Excluded(end)))
                        .all(|(_, &state)| allowed(state))
            }
        }
    }

    pub(super) fn run(&self, page: usize) -> (u8, usize) {
        assert!(page < self.pages);
        match &self.runs {
            Runs::Uniform(state) => (*state, self.pages),
            Runs::Split(runs) => {
                let end = runs
                    .range((Bound::Excluded(page), Bound::Unbounded))
                    .next()
                    .map_or(self.pages, |(&at, _)| at);
                (state_at(runs, page), end)
            }
        }
    }
}

fn state_at(runs: &BTreeMap<usize, u8>, page: usize) -> u8 {
    *runs
        .range(..=page)
        .next_back()
        .expect("initial permission run")
        .1
}
