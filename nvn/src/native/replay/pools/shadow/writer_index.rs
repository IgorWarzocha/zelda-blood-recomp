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
    // Exact geometry of an unchanged prefix, not necessarily the whole list.
    // Every removal, reorder or range change invalidates it under State's lock.
    valid: bool,
}

impl Index {
    pub(super) fn invalidate(&mut self) {
        self.valid = false;
    }

    fn prefix_maxima(&mut self, start: usize) {
        let mut end = start
            .checked_sub(1)
            .map_or(0, |index| self.entries[index].prefix_end);
        for entry in &mut self.entries[start..] {
            end = end.max(entry.range.end);
            entry.prefix_end = end;
        }
    }

    fn refresh(&mut self, writers: &[Writer]) {
        let indexed = self.entries.len();
        // Appends preserve all indexed ordinals and their exact ranges. Qualify
        // the entire new suffix before changing the retained prefix. Multiple
        // intervening batches need not be in range order.
        if !self.valid
            || indexed > writers.len()
            || writers[indexed..].windows(2).any(|pair| {
                (pair[0].range.start, pair[0].range.end) > (pair[1].range.start, pair[1].range.end)
            })
        {
            self.entries.clear();
            self.entries
                .extend(writers.iter().enumerate().map(|(writer, w)| Entry {
                    range: w.range.clone(),
                    writer,
                    prefix_end: 0,
                }));
            self.entries
                .sort_unstable_by_key(|e| (e.range.start, e.range.end));
            self.prefix_maxima(0);
            self.valid = true;
            return;
        }
        if indexed == writers.len() {
            return;
        }
        self.entries.resize_with(writers.len(), || Entry {
            range: 0..0,
            writer: 0,
            prefix_end: 0,
        });
        let mut old = indexed;
        let mut incoming = writers.len();
        let mut output = writers.len();
        // Merge backwards using the authoritative suffix as input. Destination
        // slots stay above every unread old entry; no second index is retained.
        // Equal keys place the new ordinal after old ones. Matching still emits
        // original writer order through its BTreeSet, independent of key ties.
        while incoming > indexed {
            output -= 1;
            let next = &writers[incoming - 1];
            if old != 0
                && (
                    self.entries[old - 1].range.start,
                    self.entries[old - 1].range.end,
                ) > (next.range.start, next.range.end)
            {
                old -= 1;
                self.entries.swap(old, output);
            } else {
                incoming -= 1;
                self.entries[output] = Entry {
                    range: next.range.clone(),
                    writer: incoming,
                    prefix_end: 0,
                };
            }
        }
        // Everything before output stayed in place with its original maximum.
        // Every moved or inserted entry depends on the newly merged prefix.
        self.prefix_maxima(output);
    }

    // Reductions such as dependency epochs or transfer eligibility need no
    // sorted, deduplicated list of writer ordinals. Keep original writer
    // records authoritative while visiting only the exact indexed overlap.
    pub(super) fn overlapping<'a>(
        &'a mut self,
        writers: &'a [Writer],
        range: Range<usize>,
    ) -> impl Iterator<Item = &'a Writer> {
        self.refresh(writers);
        let start = range.start;
        let end = self
            .entries
            .partition_point(|entry| entry.range.start < range.end);
        self.entries[..end]
            .iter()
            .rev()
            .take_while(move |entry| entry.prefix_end > start)
            .filter(move |entry| entry.range.end > start)
            .map(move |entry| &writers[entry.writer])
    }

    fn matching(&mut self, writers: &[Writer], ranges: &[Range<usize>]) -> Vec<usize> {
        if ranges.is_empty() {
            return Vec::new();
        }
        self.refresh(writers);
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
    fn writer_range(&self, span: &Span) -> Option<Range<usize>> {
        let (lo, hi) = if span.serial == self.span.serial {
            (span.offset, span.offset + span.size)
        } else {
            let (base, address) = self.span.cpu_address.zip(span.cpu_address)?;
            let lo = base.max(address);
            let hi = (base + self.span.size).min(address + span.size);
            (lo.saturating_sub(base), hi.saturating_sub(base))
        };
        (lo < hi).then_some(lo as usize..hi as usize)
    }

    /// A capture may postdate recording while still containing stale RAM.
    /// Project exact live writer intersections, including frozen releases.
    /// Range consumers union the result, so they never need ordinal sorting
    /// or a writer set shared across unrelated spans.
    pub(in crate::native::replay) fn owned_capture_ranges(
        &self,
        spans: &[Span],
    ) -> Result<Vec<Range<u64>>, Error> {
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let State {
            writers,
            writer_index,
            ..
        } = &mut *state;
        let mut base = 0;
        let mut covered = Vec::new();
        for span in spans {
            if let Some(range) = self.writer_range(span) {
                let (source_base, span_start) = if span.serial == self.span.serial {
                    (0, span.offset)
                } else {
                    self.span
                        .cpu_address
                        .zip(span.cpu_address)
                        .ok_or(Error::Argument)?
                };
                for writer in writer_index.overlapping(writers, range.clone()) {
                    let start = writer.range.start.max(range.start) as u64 + source_base;
                    let end = writer.range.end.min(range.end) as u64 + source_base;
                    covered.push(base + (start - span_start)..base + (end - span_start));
                }
            }
            base += span.size;
        }
        Ok(covered)
    }

    pub(in crate::native::replay) fn pending_epoch(
        &self,
        spans: &[Span],
    ) -> Result<Option<ReplayEpoch>, Error> {
        let mut state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let State {
            writers,
            writer_index,
            ..
        } = &mut *state;
        let mut latest = None;
        for range in spans.iter().filter_map(|span| self.writer_range(span)) {
            for writer in writer_index.overlapping(writers, range) {
                if latest.is_none_or(|epoch: ReplayEpoch| epoch.0 < writer.epoch.0) {
                    latest = Some(writer.epoch);
                }
            }
        }
        Ok(latest)
    }

    pub(super) fn matching_writers(&self, state: &mut State, spans: &[Span]) -> Vec<usize> {
        let ranges: Vec<_> = spans
            .iter()
            .filter_map(|span| self.writer_range(span))
            .collect();
        let State {
            writers,
            writer_index,
            ..
        } = state;
        writer_index.matching(writers, &ranges)
    }
}
