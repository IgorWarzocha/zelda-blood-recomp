//! Observe the next accepted writers to a small actual CPU release. This
//! lineage has no authority over bytes, resources or submission lifetimes.
use crate::{PhysicalSlice, allocation::Buffer};
use std::sync::{Arc, Weak};

#[derive(Default)]
pub(super) struct Probe(Vec<Watch>);

struct Watch {
    allocation: Weak<Buffer>,
    offset: u64,
    bytes: u64,
}

impl Probe {
    pub(super) fn watch(&mut self, slice: &PhysicalSlice) -> usize {
        let span = &slice.span;
        let id = Arc::as_ptr(&span.buffer);
        if !self
            .0
            .iter()
            .any(|w| w.allocation.as_ptr() == id && w.offset == span.offset && w.bytes == span.len)
        {
            self.0.retain(|w| w.allocation.strong_count() != 0);
            if self.0.len() < 8 {
                self.0.push(Watch {
                    allocation: Arc::downgrade(&span.buffer),
                    offset: span.offset,
                    bytes: span.len,
                });
            }
        }
        id as usize
    }

    pub(super) fn accepted(&self, batch: u64, lists: &[crate::Program]) {
        if self.0.is_empty() || !platform::frame_trace::selected_guest_capture_active() {
            return;
        }
        for (program, list) in lists.iter().enumerate() {
            list.trace_raw_writers(|op, kind, span| {
                for w in &self.0 {
                    let allocation = Arc::as_ptr(&span.buffer);
                    let start = w.offset.max(span.offset);
                    let end = (w.offset + w.bytes).min(span.offset + span.len);
                    if w.allocation.as_ptr() == allocation && start < end {
                        platform::frame_trace::event(
                            "nvn_raw_writer_probe",
                            format_args!(
                                "batch={batch} program={program} op={op} kind={kind} allocation={} physical={} bytes={} watch_physical={} watch_bytes={}",
                                allocation as usize,
                                span.buffer.address + start,
                                end - start,
                                span.buffer.address + w.offset,
                                w.bytes,
                            ),
                        );
                    }
                }
            });
        }
    }
}
