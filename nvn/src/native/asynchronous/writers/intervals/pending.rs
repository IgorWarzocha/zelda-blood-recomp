//! Band hints narrow exact epoch-local ownership queries.
mod epoch;
mod plans;

use super::super::suffix::WriteSuffix;
use epoch::Epoch;
use plans::{Plans, Witnesses};
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};

type Range = (u64, u64);

const BAND_WIDTH: u64 = 64;
const BASE_SHIFT: u32 = 16;
const SHIFT_STEP: u32 = 4;
const LEVELS: usize = ((64 - BASE_SHIFT) / SHIFT_STEP + 1) as usize;

fn band_base(epoch: u64) -> u64 {
    epoch & !(BAND_WIDTH - 1)
}

fn through(slot: u32) -> u64 {
    u64::MAX >> (63 - slot)
}

fn cell(level: usize, address: u64) -> u64 {
    address
        .checked_shr(BASE_SHIFT + SHIFT_STEP * level as u32)
        .unwrap_or(0)
}

fn cell_key(level: usize, address: u64) -> u64 {
    // Cells use at most 48 bits; the low nibble separates their scales.
    (address << 4) | level as u64
}

#[derive(Default)]
struct Band {
    // Keys include empty reservations until canonical retirement. The cell
    // masks index local additions only; immutable suffixes share plan geometry.
    epochs: BTreeMap<u32, Epoch>,
    plans: Plans,
    added: u64,
    levels: u16,
    at_level: [u64; LEVELS],
    cells: HashMap<u64, u64>,
    extent: Option<Range>,
}

impl Band {
    fn include(&mut self, slot: u32, (start, end): Range) {
        let bit = 1 << slot;
        self.added |= bit;
        let bits = u64::BITS - (end - start - 1).leading_zeros();
        let level = bits.saturating_sub(BASE_SHIFT).div_ceil(SHIFT_STEP) as usize;
        let first = cell(level, start);
        let last = cell(level, end - 1);
        *self.cells.entry(cell_key(level, first)).or_default() |= bit;
        if first != last {
            *self.cells.entry(cell_key(level, last)).or_default() |= bit;
        }
        self.levels |= 1 << level;
        self.at_level[level] |= bit;
        self.extent = Some(match self.extent {
            Some((lo, hi)) => (lo.min(start), hi.max(end)),
            None => (start, end),
        });
    }

    fn added_candidates(&self, (start, end): Range, allowed: u64) -> u64 {
        let live = self.added & allowed;
        if live == 0 || !self.extent.is_some_and(|(lo, hi)| start < hi && lo < end) {
            return 0;
        }
        // The common short loan window is cheaper to search directly. The
        // synopsis is maintained incrementally so bursts never rebuild it.
        if live.count_ones() <= 4 {
            return live;
        }
        let mut remaining = self.levels;
        let mut result = 0;
        while remaining != 0 {
            let level = remaining.trailing_zeros() as usize;
            remaining &= remaining - 1;
            let possible = self.at_level[level] & live & !result;
            if possible == 0 {
                continue;
            }
            let first = cell(level, start);
            let last = cell(level, end - 1);
            if last - first > 2 {
                // Bound directory probes even for full-pool consumers.
                result |= possible;
            } else {
                for address in first..=last {
                    result |= self
                        .cells
                        .get(&cell_key(level, address))
                        .copied()
                        .unwrap_or(0)
                        & possible;
                }
            }
        }
        result
    }

    fn remove(&mut self, slot: u32) {
        self.epochs.remove(&slot);
        self.added &= !(1 << slot);
        self.plans.remove(1 << slot);
    }

    fn cut(&mut self, slot: u32, range: Range, added: bool, base_hit: bool) {
        let epoch = self.epochs.get_mut(&slot).unwrap();
        epoch.cut(range, added, base_hit);
        if added && !epoch.has_added() {
            self.added &= !(1 << slot);
        }
        if base_hit && !epoch.has_base() {
            self.plans.remove(1 << slot);
        }
    }
}

#[derive(Default)]
pub(in crate::native::asynchronous::writers) struct Pending {
    bands: BTreeMap<u64, Band>,
    observation: Option<Observation>,
}

#[derive(Default)]
struct Observation {
    name: &'static str,
    queries: Cell<u64>,
    bands: Cell<u64>,
    candidates: Cell<u64>,
    indexed: Cell<u64>,
    indexed_misses: Cell<u64>,
    masked: Cell<u64>,
    plan_searches: Cell<u64>,
    plan_reuses: Cell<u64>,
    peak_bands: Cell<usize>,
}

impl Pending {
    pub(in crate::native::asynchronous::writers) fn new(name: &'static str) -> Self {
        Self {
            bands: BTreeMap::new(),
            observation: (std::env::var_os("ZELDA_WRITER_EPOCH_PROFILE").as_deref()
                == Some(std::ffi::OsStr::new("1")))
            .then(|| Observation {
                name,
                ..Observation::default()
            }),
        }
    }

    fn band(&mut self, epoch: u64) -> (u32, &mut Band) {
        let base = band_base(epoch);
        if let Some(observation) = &self.observation
            && !self.bands.contains_key(&base)
        {
            observation
                .peak_bands
                .set(observation.peak_bands.get().max(self.bands.len() + 1));
        }
        ((epoch - base) as u32, self.bands.entry(base).or_default())
    }

    pub(in crate::native::asynchronous::writers) fn begin(&mut self, epoch: u64) {
        let (slot, band) = self.band(epoch);
        band.epochs.entry(slot).or_default();
    }

    pub(in crate::native::asynchronous::writers) fn adopt(
        &mut self,
        epoch: u64,
        suffix: WriteSuffix,
    ) {
        let (slot, band) = self.band(epoch);
        band.plans.add(slot, &suffix);
        band.epochs.entry(slot).or_default().adopt(suffix);
    }

    pub(in crate::native::asynchronous::writers) fn insert(
        &mut self,
        epoch: u64,
        start: u64,
        end: u64,
    ) -> bool {
        if start >= end {
            return false;
        }
        let (slot, band) = self.band(epoch);
        if band.epochs.entry(slot).or_default().insert(start, end) {
            return true;
        }
        // Older insertions already indexed the other bytes in the union.
        band.include(slot, (start, end));
        false
    }

    pub(in crate::native::asynchronous::writers) fn latest(
        &self,
        ranges: impl IntoIterator<Item = Range>,
        excluded: Option<u64>,
    ) -> Option<u64> {
        let mut best = None;
        let mut probes = (0, 0);
        let mut suffix_probes = (0, 0, 0);
        let mut witnesses = Witnesses::default();
        for (start, end) in ranges {
            if start >= end {
                continue;
            }
            witnesses.next_range();
            'bands: for (&base, band) in self.bands.range(best.map_or(0, band_base)..).rev() {
                probes.0 += 1;
                let mut allowed = u64::MAX;
                if let Some(epoch) = excluded.filter(|&epoch| band_base(epoch) == base) {
                    allowed &= !(1 << (epoch - base));
                }
                if let Some(epoch) = best.filter(|&epoch| band_base(epoch) == base) {
                    allowed &= !through((epoch - base) as u32);
                }
                let added = band.added_candidates((start, end), allowed);
                let indexed = band.plans.candidates((start, end), allowed, &mut witnesses);
                let mut slots = added | indexed;
                while slots != 0 {
                    let slot = 63 - slots.leading_zeros();
                    let bit = 1 << slot;
                    slots ^= bit;
                    probes.1 += 1;
                    let query = band.epochs[&slot].query(
                        (start, end),
                        added & bit != 0,
                        indexed & bit != 0,
                    );
                    if query.indexed && self.observation.is_some() {
                        suffix_probes.0 += 1;
                        suffix_probes.1 += u64::from(!query.matched);
                        suffix_probes.2 += u64::from(query.masked);
                    }
                    if query.matched {
                        best = Some(base + u64::from(slot));
                        break 'bands;
                    }
                }
            }
        }
        if let Some(stats) = &self.observation {
            let queries = stats.queries.get() + 1;
            stats.queries.set(queries);
            stats.bands.set(stats.bands.get() + probes.0);
            stats.candidates.set(stats.candidates.get() + probes.1);
            stats.indexed.set(stats.indexed.get() + suffix_probes.0);
            stats
                .indexed_misses
                .set(stats.indexed_misses.get() + suffix_probes.1);
            stats.masked.set(stats.masked.get() + suffix_probes.2);
            stats
                .plan_searches
                .set(stats.plan_searches.get() + witnesses.searches);
            stats
                .plan_reuses
                .set(stats.plan_reuses.get() + witnesses.reused);
            if queries >= 65_536 && queries.is_power_of_two() {
                eprintln!(
                    "nvn: pending writer epoch index={} queries={queries} band_probes={} exact_epoch_probes={} peak_bands={} current_bands={} indexed_probes={} indexed_misses={} mask_probes={} plan_searches={} plan_reuses={}",
                    stats.name,
                    stats.bands.get(),
                    stats.candidates.get(),
                    stats.peak_bands.get(),
                    self.bands.len(),
                    stats.indexed.get(),
                    stats.indexed_misses.get(),
                    stats.masked.get(),
                    stats.plan_searches.get(),
                    stats.plan_reuses.get(),
                );
            }
        }
        best
    }

    pub(in crate::native::asynchronous::writers) fn has_other_epoch(
        &self,
        excluded: Option<u64>,
    ) -> bool {
        if self.bands.len() > 1 {
            return true;
        }
        self.bands.first_key_value().is_some_and(|(&base, band)| {
            band.epochs.len() > 1
                || excluded
                    != band
                        .epochs
                        .first_key_value()
                        .map(|(&slot, _)| base + u64::from(slot))
        })
    }

    pub(in crate::native::asynchronous::writers) fn release_epoch(&mut self, epoch: u64) {
        let base = band_base(epoch);
        if let std::collections::btree_map::Entry::Occupied(mut entry) = self.bands.entry(base) {
            entry.get_mut().remove((epoch - base) as u32);
            if entry.get().epochs.is_empty() {
                entry.remove();
            }
        }
    }

    pub(in crate::native::asynchronous::writers) fn release_through(&mut self, completed: u64) {
        let base = band_base(completed);
        let last_slot = (completed - base) as u32;
        while let Some((&start, _)) = self.bands.first_key_value() {
            if start < base || (start == base && last_slot == 63) {
                self.bands.pop_first();
            } else {
                break;
            }
        }
        if let std::collections::btree_map::Entry::Occupied(mut entry) = self.bands.entry(base) {
            let band = entry.get_mut();
            while band
                .epochs
                .first_key_value()
                .is_some_and(|(&slot, _)| slot <= last_slot)
            {
                band.epochs.pop_first();
            }
            let retired = through(last_slot);
            band.added &= !retired;
            band.plans.remove(retired);
            if band.epochs.is_empty() {
                entry.remove();
            }
        }
    }

    pub(in crate::native::asynchronous::writers) fn release_ranges_through(
        &mut self,
        completed: u64,
        cuts: &[Range],
    ) {
        let limit = band_base(completed);
        for (&base, band) in self.bands.range_mut(..=limit) {
            let eligible = through((completed - base).min(63) as u32);
            for &(lo, hi) in cuts {
                if lo >= hi {
                    continue;
                }
                let added = band.added_candidates((lo, hi), eligible);
                let indexed = band
                    .plans
                    .candidates((lo, hi), eligible, &mut Witnesses::default());
                let mut slots = added | indexed;
                while slots != 0 {
                    let slot = slots.trailing_zeros();
                    let bit = 1 << slot;
                    slots &= slots - 1;
                    band.cut(slot, (lo, hi), added & bit != 0, indexed & bit != 0);
                }
            }
        }
        // Partial cuts may leave stale positive cells. They never add exact
        // ownership: every hit still consults the original slot, and a retired
        // band discards its directory together with its last reservation.
    }
}
