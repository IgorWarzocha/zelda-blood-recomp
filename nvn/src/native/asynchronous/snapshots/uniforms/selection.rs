//! Admit packet slices directly against the earlier live-writer observation.
use super::*;
use crate::native::virtual_pool::Span;
use std::ops::Range;

pub(super) fn append_snapshot(
    output: &mut Vec<CapturedInputPart>,
    source: &Snapshot,
    span: Span,
    base: u64,
    owners: &[Range<u64>],
) -> bool {
    let lo = span.offset.max(source.offset);
    let hi = (span.offset + span.size).min(source.offset + source.bytes.len() as u64);
    if lo >= hi {
        return false;
    }
    // Intersected against the original capture length above; local offsets
    // fit usize even when the backing-relative addresses do not.
    let mut at = (lo - source.offset) as usize;
    let end = (hi - source.offset) as usize;
    let mut valid = |start, end| {
        let mut at = start;
        for changed in invalidation::overlapping(&source.cpu_changed, start, end) {
            append(
                output,
                source,
                span,
                base,
                at..changed.start.min(end),
                false,
                owners,
            );
            let lo = at.max(changed.start);
            let hi = end.min(changed.end);
            append(output, source, span, base, lo..hi, true, owners);
            at = hi;
        }
        append(output, source, span, base, at..end, false, owners);
    };
    for cut in invalidation::overlapping(&source.invalid, at, end) {
        valid(at, cut.start.min(end));
        at = at.max(cut.end).min(end);
    }
    valid(at, end);
    true
}

fn append(
    output: &mut Vec<CapturedInputPart>,
    source: &Snapshot,
    span: Span,
    base: u64,
    range: Range<usize>,
    cpu_changed: bool,
    owners: &[Range<u64>],
) {
    if range.is_empty() {
        return;
    }
    let start = base + (source.offset + range.start as u64 - span.offset);
    let end = start + (range.end - range.start) as u64;
    let mut push = |from, to| {
        output.push(CapturedInputPart {
            output: from..to,
            bytes: source.bytes.bytes.clone(),
            offset: source.bytes.offset + range.start + (from - start) as usize,
            cpu_changed,
            completed_gpu: false,
        });
    };
    // Queue-time CPU deltas outrank an older writer. Ordinary snapshots can
    // postdate its recording but still contain the pre-publication RAM bytes.
    if cpu_changed || owners.is_empty() {
        push(start, end);
        return;
    }
    let first = owners.partition_point(|owner| owner.end <= start);
    let mut at = start;
    for owner in owners[first..].iter().take_while(|owner| owner.start < end) {
        if at < owner.start {
            push(at, owner.start);
        }
        at = owner.end.min(end);
    }
    if at < end {
        push(at, end);
    }
}
