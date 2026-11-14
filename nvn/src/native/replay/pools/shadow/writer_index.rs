//! A lock-local overlap accelerator; original writers still own every decision.
use super::*;
use std::collections::BTreeSet;

struct Entry {
    range: Range<usize>,
    writer: usize,
    prefix_end: usize,
}

#[derive(Default)]
pub(super) struct Index {
    entries: Vec<Entry>,
    valid: bool,
}

impl Index {
    pub(super) fn invalidate(&mut self) {
        self.valid = false;
    }

    fn matching(&mut self, writers: &[Writer], ranges: &[Range<usize>]) -> Vec<usize> {
        if ranges.is_empty() {
            return Vec::new();
        }
        if !self.valid {
            self.entries.clear();
            self.entries
                .extend(writers.iter().enumerate().map(|(writer, w)| Entry {
                    range: w.range.clone(),
                    writer,
                    prefix_end: 0,
                }));
            self.entries
                .sort_unstable_by_key(|e| (e.range.start, e.range.end));
            let mut end = 0;
            for entry in &mut self.entries {
                end = end.max(entry.range.end);
                entry.prefix_end = end;
            }
            self.valid = true;
        }
        let mut matches = BTreeSet::new();
        for range in ranges {
            let mut at = self.entries.partition_point(|e| e.range.start < range.end);
            while at != 0 {
                at -= 1;
                let entry = &self.entries[at];
                if entry.prefix_end <= range.start {
                    break;
                }
                if entry.range.end > range.start {
                    matches.insert(entry.writer);
                }
            }
        }
        matches.into_iter().collect()
    }
}

impl Shadow {
    pub(super) fn matching_writers(&self, state: &mut State, spans: &[Span]) -> Vec<usize> {
        let mut ranges = Vec::new();
        for span in spans {
            let range = if span.serial == self.span.serial {
                Some((span.offset, span.offset + span.size))
            } else {
                self.span
                    .cpu_address
                    .zip(span.cpu_address)
                    .map(|(base, address)| {
                        let lo = base.max(address);
                        let hi = (base + self.span.size).min(address + span.size);
                        (lo.saturating_sub(base), hi.saturating_sub(base))
                    })
            };
            if let Some((lo, hi)) = range
                && lo < hi
            {
                ranges.push(lo as usize..hi as usize);
            }
        }
        let State {
            writers,
            writer_index,
            ..
        } = state;
        writer_index.matching(writers, &ranges)
    }
}
