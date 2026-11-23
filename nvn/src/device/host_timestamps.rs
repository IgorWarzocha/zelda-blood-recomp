//! Retain demand from a real timestamp reader, not visibility from an old
//! writer. A fresh, exact typed report can release that storage in its batch.
use crate::{
    PhysicalSlice, Program,
    allocation::{Buffer, Span},
};
use std::sync::{Arc, Weak};

#[derive(Default)]
pub(super) struct Demand(Vec<(Weak<Buffer>, u64)>);

impl Demand {
    pub(super) fn observed(&mut self, slice: &PhysicalSlice) {
        let span = &slice.span;
        if span.len != 16 || !slice.has_raw_host_mapping() || self.contains(span) {
            return;
        }
        self.0.retain(|(owner, _)| owner.strong_count() != 0);
        if self.0.len() < 32 {
            self.0.push((Arc::downgrade(&span.buffer), span.offset));
        }
    }

    pub(super) fn destinations<'a>(&self, programs: &'a [Program]) -> Vec<&'a Span> {
        let mut spans: Vec<&Span> = Vec::new();
        if self.0.is_empty() {
            return spans;
        }
        for span in programs.iter().flat_map(Program::timestamp_destinations) {
            if span.len == 16
                && self.contains(span)
                && !spans.iter().any(|prior| prior.overlaps(span))
            {
                spans.push(span);
            }
        }
        spans
    }

    fn contains(&self, span: &Span) -> bool {
        self.0.iter().any(|(allocation, offset)| {
            allocation.as_ptr() == Arc::as_ptr(&span.buffer) && *offset == span.offset
        })
    }
}
