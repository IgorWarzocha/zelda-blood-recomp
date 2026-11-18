//! Overlay one command's disjoint accesses without shifting the ledger per binding.
use super::{Access, BufferBarriers, Ranges, Span, State};

impl Ranges {
    pub(super) fn record_disjoint(
        &mut self,
        accesses: &[Access],
        barriers: &mut BufferBarriers<'_>,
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
                barriers,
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
        let mut first = self.ranges.partition_point(|span| span.end <= start);
        let mut last = self.ranges.partition_point(|span| span.start < end);
        let mut old = &self.ranges[first..last];
        let mut pending = pop(&mut old);
        replacement.clear();
        for access in accesses {
            // The only partial old span is the one at the cursor. Copy any
            // complete untouched interior as a slice, not as hazard events.
            if let Some(span) = pending.filter(|span| span.start < access.range.0) {
                let until = span.end.min(access.range.0);
                push(replacement, Span { end: until, ..span });
                pending = if until == span.end {
                    if old.first().is_some_and(|next| next.end <= access.range.0) {
                        let gap = old.partition_point(|next| next.end <= access.range.0);
                        append(replacement, &old[..gap]);
                        old = &old[gap..];
                    }
                    let mut next = pop(&mut old);
                    if let Some(next) = next.as_mut().filter(|next| next.start < access.range.0) {
                        push(
                            replacement,
                            Span {
                                end: access.range.0,
                                ..*next
                            },
                        );
                        next.start = access.range.0;
                    }
                    next
                } else {
                    Some(Span {
                        start: until,
                        ..span
                    })
                };
            }
            if access.write {
                // Writes replace covered state uniformly, regardless of
                // previous boundaries. Only existing overlaps have hazards.
                let end = access.range.1;
                while let Some(span) = pending.filter(|span| span.start < end) {
                    let mut previous = span.state;
                    barriers.push(
                        access.range.0.max(span.start),
                        end.min(span.end),
                        previous.record(access.stage, true),
                    );
                    pending = if span.end <= end {
                        pop(&mut old)
                    } else {
                        // Keep the untouched tail's original producer/readers.
                        Some(Span { start: end, ..span })
                    };
                }
                push(
                    replacement,
                    Span {
                        start: access.range.0,
                        end,
                        state: State {
                            writer: access.stage,
                            ..State::default()
                        },
                    },
                );
                continue;
            }
            let mut cursor = access.range.0;
            while cursor < access.range.1 {
                let (until, mut state) = match pending {
                    Some(span) if span.start <= cursor => {
                        let until = span.end.min(access.range.1);
                        pending = if until == span.end {
                            pop(&mut old)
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
                barriers.push(cursor, until, state.record(access.stage, false));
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
        append(replacement, old);
        // The overlaid runs are already joined as they are built. Fix only
        // the two splice edges; rescanning the interior would revisit holes.
        if let Some(previous) = first.checked_sub(1).map(|i| self.ranges[i]) {
            let next = &mut replacement[0];
            if previous.end == next.start && previous.state == next.state {
                next.start = previous.start;
                first -= 1;
            }
        }
        if let Some(next) = self.ranges.get(last) {
            let previous = replacement.last_mut().unwrap();
            if previous.end == next.start && previous.state == next.state {
                previous.end = next.end;
                last += 1;
            }
        }
        // One shared scratch owner amortises allocation across all buffers.
        // Shift the unaffected suffix only once for this complete command.
        self.ranges.splice(first..last, replacement.drain(..));
    }
}

fn pop(spans: &mut &[Span]) -> Option<Span> {
    let (first, tail) = spans.split_first()?;
    *spans = tail;
    Some(*first)
}

fn append(target: &mut Vec<Span>, spans: &[Span]) {
    if let Some((&first, tail)) = spans.split_first() {
        push(target, first);
        target.extend_from_slice(tail);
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
