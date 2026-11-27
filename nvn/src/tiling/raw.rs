//! Physical raw buffer effects; the guest byte-authority mask is separate.
use super::{Transfer, region::merge};
use crate::allocation::Span;
use std::ops::Range;

impl Transfer {
    pub(super) fn hazard_ranges(&self) -> impl Iterator<Item = Range<u64>> + '_ {
        self.raw_runs
            .is_empty()
            .then(|| self.raw.offset..self.raw.offset + self.raw.len)
            .into_iter()
            .chain(self.raw_runs.iter().cloned())
    }

    pub(crate) fn visit_raw(&self, mut visit: impl FnMut(&Span)) {
        if self.raw_runs.is_empty() {
            visit(&self.raw);
        } else {
            let mut span = self.raw.clone();
            for range in &self.raw_runs {
                span.offset = range.start;
                span.len = range.end - range.start;
                visit(&span);
            }
        }
    }

    pub(super) fn append_raw_hazards(&mut self, next: &Self) {
        let ranges = self.hazard_ranges().chain(next.hazard_ranges()).collect();
        let ranges = merge(ranges);
        let end = (self.raw.offset + self.raw.len).max(next.raw.offset + next.raw.len);
        self.raw.offset = self.raw.offset.min(next.raw.offset);
        self.raw.len = end - self.raw.offset;
        self.raw_runs = if (2..=MAX_RAW_HAZARDS).contains(&ranges.len()) {
            ranges
        } else {
            Vec::new()
        };
    }
}

// Alias shader reads and reverse atomics touch containing 32-bit words. Keep
// word-aligned holes out of the dependency ledger unless a very fragmented
// mask would explode the native barrier plan. Byte ownership is still exact.
const MAX_RAW_HAZARDS: usize = 128;

pub(super) fn word_runs(exact: &[Range<u64>], base: u64) -> Vec<Range<u64>> {
    let mut rows: Vec<Range<u64>> = Vec::new();
    for range in exact {
        let start = (base + range.start) & !3;
        let end = (base + range.end).next_multiple_of(4);
        if let Some(last) = rows.last_mut()
            && start <= last.end
        {
            last.end = last.end.max(end);
            continue;
        }
        if rows.len() == MAX_RAW_HAZARDS {
            return Vec::new();
        }
        rows.push(start..end);
    }
    if rows.len() == 1 { Vec::new() } else { rows }
}
