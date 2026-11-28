//! Index only the original blocked fragments. Touches nominate command
//! positions; the separate byte union proves complete writer coverage.
use super::{PhysicalSlice, extent};
use crate::hazards::Ranges;

struct Row {
    start: u64,
    end: u64,
    max_end: u64,
    original: usize,
}

pub(super) struct Demand {
    rows: Vec<Row>,
    last: Vec<Option<usize>>,
    missing: Ranges,
}

impl Demand {
    pub(super) fn new(raw: &[PhysicalSlice]) -> Self {
        let mut rows: Vec<_> = raw
            .iter()
            .enumerate()
            .map(|(original, span)| {
                let (start, end) = extent(span);
                Row {
                    start,
                    end,
                    max_end: end,
                    original,
                }
            })
            .collect();
        rows.sort_unstable_by_key(|row| row.start);
        let mut missing = Ranges::default();
        let mut max_end = 0;
        for row in &mut rows {
            missing.insert(row.start, row.end);
            max_end = max_end.max(row.end);
            row.max_end = max_end;
        }
        Self {
            rows,
            last: vec![None; raw.len()],
            missing,
        }
    }

    pub(super) fn observe(&mut self, program: usize, start: u64, end: u64, write: bool) {
        if end <= self.rows[0].start || start >= self.rows.last().unwrap().max_end {
            return;
        }
        // Prefix maxima keep a short search even for overlapping fragments,
        // without mistaking a bounding envelope for any individual demand.
        let first = self.rows.partition_point(|row| row.max_end <= start);
        let mut touched = false;
        for row in &self.rows[first..] {
            if row.start >= end {
                break;
            }
            if row.end > start {
                self.last[row.original] = Some(program);
                touched = true;
            }
        }
        if write && touched {
            self.missing.remove(start, end);
        }
    }

    pub(super) fn lend(&mut self, program: usize, touches: &Ranges, writes: &Ranges) {
        for row in &self.rows {
            if touches.overlaps(row.start, row.end) {
                self.last[row.original] = Some(program);
            }
        }
        if let Some(bounds) = self.missing.bounds() {
            writes.intersections(bounds.start, bounds.end, |lo, hi| {
                self.missing.remove(lo, hi)
            });
        }
    }

    pub(super) fn last(&self, original: usize) -> Option<usize> {
        self.last[original]
    }

    pub(super) fn missing(&self) -> &Ranges {
        &self.missing
    }
}
