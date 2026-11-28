//! Lazy source-owned positions for exact raw outputs and their final readers.
//! No page alignment, fixed report width or address-only allocation identity.
use super::reports::Selection;
use crate::{
    allocation::{Buffer, Span},
    hazards::Ranges,
    program::{Source, buffers},
};
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone, Copy)]
struct Touch {
    end: u64,
    after: usize,
}

struct Allocation {
    owner: Arc<Buffer>,
    touches: BTreeMap<u64, Touch>,
    writes: Ranges,
}

impl Allocation {
    fn split(&mut self, at: u64) {
        if let Some((&start, &touch)) = self.touches.range(..at).next_back()
            && at < touch.end
        {
            self.touches.get_mut(&start).unwrap().end = at;
            self.touches.insert(at, touch);
        }
    }

    fn record(&mut self, span: &Span, after: usize, write: bool) {
        if span.len == 0 {
            return;
        }
        let (start, end) = (span.offset, span.offset + span.len);
        self.split(start);
        self.split(end);
        while let Some((&old, _)) = self.touches.range(start..end).next() {
            self.touches.remove(&old);
        }
        self.touches.insert(start, Touch { end, after });
        if write {
            self.writes.insert(start, end);
        }
    }

    fn select(&self, allocation: usize, span: &Span) -> Option<Selection> {
        let end = span.offset.checked_add(span.len)?;
        if span.len == 0 || !Arc::ptr_eq(&self.owner, &span.buffer) {
            return None;
        }
        let mut gap = false;
        self.writes.gaps(span.offset, end, |_, _| gap = true);
        if gap {
            return None;
        }
        let (&first, first_touch) = self.touches.range(..=span.offset).next_back()?;
        if first_touch.end <= span.offset {
            return None;
        }
        let mut cursor = span.offset;
        let mut after = 0;
        for (&start, touch) in self.touches.range(first..end) {
            if start > cursor {
                return None;
            }
            after = after.max(touch.after);
            cursor = touch.end.min(end);
        }
        (cursor == end).then_some(Selection {
            after,
            allocation,
            offset: span.offset,
            len: span.len,
        })
    }
}

/// Build only when an actual blocked reader requests this Source. Subsequent
/// demands query intersecting retained intervals instead of walking operations.
#[derive(Default)]
pub(in crate::program) struct Outputs(BTreeMap<usize, Allocation>);

impl Outputs {
    pub fn new(source: &Source) -> Self {
        let mut out = Self::default();
        let writers = &source.metadata().publication.raw_writers;
        if writers.is_empty() {
            return out;
        }
        for (index, op) in source.ops.iter().enumerate() {
            buffers::visit(op, |span, scope| {
                let start = span.buffer.address + span.offset;
                if !scope.write && !writers.overlaps(start, start + span.len) {
                    return;
                }
                out.0
                    .entry(Arc::as_ptr(&span.buffer) as usize)
                    .or_insert_with(|| Allocation {
                        owner: span.buffer.clone(),
                        touches: BTreeMap::new(),
                        writes: Ranges::default(),
                    })
                    .record(span, index, scope.write);
            });
        }
        out
    }

    pub(super) fn select(&self, span: &Span) -> Option<Selection> {
        let allocation = Arc::as_ptr(&span.buffer) as usize;
        self.0.get(&allocation)?.select(allocation, span)
    }

    pub(super) fn destination(&self, selection: &Selection) -> Span {
        Span {
            buffer: self.0[&selection.allocation].owner.clone(),
            offset: selection.offset,
            len: selection.len,
        }
    }
}
