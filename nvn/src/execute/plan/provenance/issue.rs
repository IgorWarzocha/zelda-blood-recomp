//! Selected decisions borrow the accepted submission's original receipt.
//! Join its timeline/value to nvn_graphics_transfer_retirement, not to
//! a timestamp match, fault verdict, or CPU-visible publication.
use super::{EVENT, Sample, frame_trace, window};
use crate::{Submission, execute::Launch};
use std::{
    collections::HashMap,
    sync::{Arc, Weak},
};

const MAX_SCANNED: usize = 250_000;
const MAX_ACCEPTED: usize = 4096;

#[derive(Default)]
pub(super) struct Window {
    launches: HashMap<usize, (Weak<Launch>, Sample)>,
    scanned: usize,
    accepted: usize,
    capped: bool,
}

pub(crate) struct Occurrence<'a> {
    pub launch: &'a Arc<Launch>,
    pub source: u64,
    pub op: usize,
    pub program: usize,
    pub stream: usize,
    pub gated: bool,
}

#[cold]
pub(crate) fn mark_launch(launch: &Arc<Launch>, sample: Sample) {
    let label = Arc::as_ptr(launch) as usize;
    // Pin the allocation, not the Launch or any of its operands. This is
    // bounded by the original site and visit limits.
    window()
        .lock()
        .unwrap()
        .issue
        .launches
        .insert(label, (Arc::downgrade(launch), sample));
}

#[cold]
pub(crate) fn accepted<'a>(
    receipt: &Submission,
    occurrences: impl Iterator<Item = Occurrence<'a>>,
) {
    let mut window = window().lock().unwrap();
    let issue = &mut window.issue;
    if issue.capped || issue.launches.is_empty() {
        return;
    }
    let timeline = receipt.timeline.trace_id;
    let value = receipt.value();
    let accepted_ns = receipt.trace_accepted_ns;
    let mut selected = Vec::new();
    for occurrence in occurrences {
        if issue.scanned == MAX_SCANNED || issue.accepted == MAX_ACCEPTED {
            issue.capped = true;
            break;
        }
        issue.scanned += 1;
        let label = Arc::as_ptr(occurrence.launch) as usize;
        if let Some((_, sample)) = issue.launches.get(&label) {
            issue.accepted += 1;
            selected.push((*sample, occurrence));
        }
    }
    let capped = issue.capped;
    drop(window);
    for (sample, occurrence) in selected {
        frame_trace::event(
            EVENT,
            format_args!(
                "edge=accepted site={:x} visit={} source={} op={} issued_program={} stream={} timeline={timeline} value={value} accepted_ns={accepted_ns} gated={} scope=submission_tail",
                sample.site,
                sample.visit,
                occurrence.source,
                occurrence.op,
                occurrence.program,
                occurrence.stream,
                occurrence.gated,
            ),
        );
    }
    if capped {
        frame_trace::event(
            EVENT,
            format_args!("coverage=issue_cap max_scans={MAX_SCANNED} max_accepted={MAX_ACCEPTED}"),
        );
    }
}
