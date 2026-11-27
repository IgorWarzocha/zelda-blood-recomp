//! Join the selected binding decision to the source actually accepted by NVN.
//! No new submission, wait, GPU readback, or fault/guest-publication claim.
use super::{EVENT, Sample, enabled, frame_trace, window};
use crate::{Submission, execute::Launch, timeline::Timeline};
use std::{
    collections::{HashMap, VecDeque},
    sync::{Arc, Weak},
};

const MAX_SCANNED: usize = 250_000;
const MAX_ACCEPTED: usize = 4096;

#[derive(Default)]
pub(super) struct Window {
    launches: HashMap<usize, (Weak<Launch>, Sample)>,
    timelines: HashMap<usize, Watched>,
    scanned: usize,
    accepted: usize,
    capped: bool,
}

struct Watched {
    _timeline: Weak<Timeline>,
    pending: VecDeque<u64>,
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
    let timeline = Arc::as_ptr(&receipt.timeline) as usize;
    let value = receipt.value();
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
    if !selected.is_empty() {
        let row = issue.timelines.entry(timeline).or_insert_with(|| Watched {
            _timeline: Arc::downgrade(&receipt.timeline),
            pending: VecDeque::new(),
        });
        if row.pending.back() != Some(&value) {
            row.pending.push_back(value);
        }
    }
    let capped = issue.capped;
    drop(window);
    for (sample, occurrence) in selected {
        frame_trace::event(
            EVENT,
            format_args!(
                "edge=accepted site={:x} visit={} source={} op={} issued_program={} stream={} timeline={timeline:x} value={value} gated={} scope=submission_tail",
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

#[inline]
pub(crate) fn physical_observed(timeline: &Arc<Timeline>, observed: u64) {
    if enabled() {
        observed_selected(timeline, observed);
    }
}

#[cold]
fn observed_selected(timeline: &Arc<Timeline>, observed: u64) {
    let timeline = Arc::as_ptr(timeline) as usize;
    let mut window = window().lock().unwrap();
    let Some(row) = window.issue.timelines.get_mut(&timeline) else {
        return;
    };
    let completed = row.pending.partition_point(|value| *value <= observed);
    if completed == 0 {
        return;
    }
    row.pending.drain(..completed);
    drop(window);
    frame_trace::event(
        EVENT,
        format_args!(
            "edge=physical_observed timeline={timeline:x} value={observed} tracked_receipts={completed} scope=physical_only"
        ),
    );
}
