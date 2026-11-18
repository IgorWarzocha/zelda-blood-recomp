//! Overlay one command's disjoint accesses without shifting the ledger per binding.
use super::{Access, Barrier, Buffer, Span, State};

impl Buffer {
    pub(super) fn record_disjoint(
        &mut self,
        accesses: &[Access],
        barrier: &mut Barrier,
        replacement: &mut Vec<Span>,
    ) {
        let Some(first_access) = accesses.first() else {
            return;
        };
        if accesses.len() == 1 {
            self.record_span(
                first_access.range,
                first_access.stage,
                first_access.write,
                barrier,
            );
            return;
        }
        if accesses.iter().all(|access| {
            !access.write && self.read_covered(access.range.0, access.range.1, access.stage)
        }) {
            return;
        }
        let start = first_access.range.0;
        let end = accesses.last().unwrap().range.1;
        let first = self.ranges.partition_point(|span| span.end <= start);
        let last = self.ranges.partition_point(|span| span.start < end);
        let mut old = self.ranges[first..last].iter().copied();
        let mut pending = old.next();
        replacement.clear();
        for access in accesses {
            // Copy untouched geometry, including real gaps between declarations.
            while let Some(span) = pending.filter(|span| span.start < access.range.0) {
                let until = span.end.min(access.range.0);
                push(replacement, Span { end: until, ..span });
                pending = if until == span.end {
                    old.next()
                } else {
                    Some(Span {
                        start: until,
                        ..span
                    })
                };
            }
            let mut cursor = access.range.0;
            while cursor < access.range.1 {
                let (until, mut state) = match pending {
                    Some(span) if span.start <= cursor => {
                        let until = span.end.min(access.range.1);
                        pending = if until == span.end {
                            old.next()
                        } else {
                            Some(Span {
                                start: until,
                                ..span
                            })
                        };
                        (until, span.state)
                    }
                    next => (
                        next.map_or(access.range.1, |span| span.start.min(access.range.1)),
                        State::default(),
                    ),
                };
                barrier.include(state.record(access.stage, access.write));
                push(
                    replacement,
                    Span {
                        start: cursor,
                        end: until,
                        state,
                    },
                );
                cursor = until;
            }
        }
        if let Some(span) = pending {
            push(replacement, span);
        }
        for span in old {
            push(replacement, span);
        }
        // One shared scratch owner amortises allocation across all buffers.
        // Shift the unaffected suffix only once for this complete command.
        self.ranges.splice(first..last, replacement.drain(..));
        self.coalesce(start, end);
    }
}

fn push(spans: &mut Vec<Span>, span: Span) {
    if let Some(previous) = spans.last_mut() {
        if previous.end == span.start && previous.state == span.state {
            previous.end = span.end;
            return;
        }
    }
    spans.push(span);
}
