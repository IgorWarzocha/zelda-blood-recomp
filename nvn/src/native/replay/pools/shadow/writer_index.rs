//! Project backing and CPU alias ranges onto maintained writer membership.
use super::*;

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
        let state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let writers = &state.writers;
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
                writers.visit_overlapping(range.clone(), |writer| {
                    let start = writer.range.start.max(range.start) as u64 + source_base;
                    let end = writer.range.end.min(range.end) as u64 + source_base;
                    covered.push(base + (start - span_start)..base + (end - span_start));
                });
            }
            base += span.size;
        }
        Ok(covered)
    }

    pub(in crate::native::replay) fn pending_epoch(
        &self,
        spans: &[Span],
    ) -> Result<Option<ReplayEpoch>, Error> {
        let state = self.state.lock().map_err(|_| Error::Argument)?;
        if state.faulted {
            return Err(Error::Renderer(vk::Error::Device));
        }
        let writers = &state.writers;
        let mut latest = None;
        for range in spans.iter().filter_map(|span| self.writer_range(span)) {
            writers.visit_overlapping(range, |writer| {
                if latest.is_none_or(|epoch: ReplayEpoch| epoch.0 < writer.epoch.0) {
                    latest = Some(writer.epoch);
                }
            });
        }
        Ok(latest)
    }

    pub(super) fn matching_writers(&self, state: &State, spans: &[Span]) -> Vec<u64> {
        state
            .writers
            .matching(spans.iter().filter_map(|span| self.writer_range(span)))
    }
}
