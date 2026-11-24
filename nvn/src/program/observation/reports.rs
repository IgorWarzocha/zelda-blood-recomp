//! Retain the complete blocked publication interval and its last report cut.
//! Original source indices carry immutable allocation identity through caching.
use super::super::{Compiled, Program, Source, buffers, ordered, regions::Entry, stream::Stream};
use crate::{PhysicalSlice, allocation::Span, commands::Op, hazards::Ranges};
use std::{collections::BTreeMap, sync::Arc};

/// All fields describe operands of the same retained immutable Source. No
/// historical physical owner or address-only identity enters the encoding key.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::program) struct Selection {
    after: usize,
    anchor: usize,
    offset: u64,
    len: u64,
}

impl Selection {
    fn destination(&self, source: &Source) -> Span {
        let anchor = destination(&source.ops[self.anchor]).expect("retained report operand");
        Span {
            buffer: anchor.buffer.clone(),
            offset: self.offset,
            len: self.len,
        }
    }
}

pub(in crate::program) struct Pending {
    pub entry: usize,
    destinations: Vec<Span>,
}

impl Pending {
    pub fn recorded(self, after_command: usize) -> Cut {
        Cut {
            after_command,
            destinations: self.destinations.into_boxed_slice(),
        }
    }
}

pub(crate) struct Cut {
    pub(crate) after_command: usize,
    destinations: Box<[Span]>,
}

impl Cut {
    pub(crate) fn covers(&self, slice: &PhysicalSlice) -> bool {
        self.destinations.iter().any(|span| {
            Arc::ptr_eq(&span.buffer, &slice.span.buffer)
                && span.offset <= slice.span.offset
                && slice.span.offset + slice.span.len <= span.offset + span.len
        })
    }
}

fn destination(op: &Op) -> Option<&Span> {
    match op {
        Op::Timestamp(report) | Op::SampleReport(_, report) if report.dst.len == 16 => {
            Some(&report.dst)
        }
        _ => None,
    }
}

fn covers(ranges: &Ranges, start: u64, end: u64) -> bool {
    let mut gap = false;
    ranges.gaps(start, end, |_, _| gap = true);
    !gap
}

/// Source sealing already visits each original report. Retain its exact
/// aligned output cells and last report ordinal with the Source's allocation
/// owners. Linking visits only cells overlapping the actual demanded interval.
#[derive(Default)]
pub(in crate::program) struct Outputs(BTreeMap<usize, BTreeMap<u64, usize>>);

impl Outputs {
    pub fn record(&mut self, index: usize, op: &Op) {
        let Some(span) = destination(op).filter(|span| span.offset.is_multiple_of(16)) else {
            return;
        };
        self.0
            .entry(Arc::as_ptr(&span.buffer) as usize)
            .or_default()
            .insert(span.offset, index);
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn select(&self, source: &Source, span: &Span) -> Option<Selection> {
        let rows = self.0.get(&(Arc::as_ptr(&span.buffer) as usize))?;
        let end = span.offset + span.len;
        let mut cursor = span.offset;
        let mut anchor = None;
        let mut after = 0;
        for (&offset, &index) in rows.range((span.offset & !15)..end) {
            if offset > cursor {
                return None;
            }
            anchor.get_or_insert(index);
            after = after.max(index);
            cursor = (offset + 16).min(end);
        }
        let anchor = anchor?;
        let original = destination(&source.ops[anchor])?;
        if cursor != end || !Arc::ptr_eq(&original.buffer, &span.buffer) {
            return None;
        }
        Some(Selection {
            after,
            anchor,
            offset: span.offset,
            len: span.len,
        })
    }
}

/// A complete required fragment gets one cut after its last report, never one
/// per report. Source ownership prevents allocation-identity reuse on a lookup.
pub(in crate::program) fn nominations(
    program: &Compiled,
    demands: &[PhysicalSlice],
) -> Box<[Selection]> {
    if demands.is_empty() || program.gate.is_some() || !program.tail.is_empty() {
        return Box::default();
    }
    let source = &program.source;
    let reports = &source.metadata().publication.report_outputs;
    let mut selected = demands
        .iter()
        .filter_map(|demand| reports.select(source, &demand.span))
        .collect::<Vec<_>>();
    selected.sort_unstable();
    selected.dedup();
    selected.into_boxed_slice()
}

pub(in crate::program) fn supported(op: &Op) -> bool {
    match op {
        Op::Scene(_) => false,
        Op::Launch(launch) => launch.imported_readonly_storage().next().is_none(),
        _ => true,
    }
}

/// Bind source-relative selected intervals to the same original allocations
/// while expanding the actual original operations and their alias bridges once.
pub(in crate::program) fn entries<'a>(
    streams: impl Iterator<Item = Stream<'a>>,
) -> (Vec<Entry<'a>>, Vec<Pending>) {
    let mut entries = Vec::new();
    let mut cuts = Vec::new();
    for (source, stream) in streams.enumerate() {
        let mut selected = stream.report_cuts.iter().peekable();
        for (op, original, index) in
            ordered::interleaved_positions(stream.source, stream.bridges, stream.launches)
        {
            let mut destinations = Vec::new();
            if original {
                while let Some(cut) = selected.next_if(|cut| cut.after == index) {
                    destinations.push(cut.destination(stream.source));
                }
            }
            let report_cut = !destinations.is_empty();
            if report_cut {
                cuts.push(Pending {
                    entry: entries.len(),
                    destinations,
                });
            }
            entries.push(Entry {
                source,
                op,
                gate: if original { stream.gate } else { None },
                report_cut,
            });
        }
    }
    (entries, cuts)
}

/// One reverse walk proves final report-writer coverage and no later touch for
/// each whole required interval. Bound launches, aliases and fused tails all
/// participate. A partial report union or non-report overwrite declines the cut.
pub(in crate::program) fn qualify(
    entries: &mut [Entry<'_>],
    cuts: &mut Vec<Pending>,
    enabled: bool,
) {
    if cuts.is_empty() {
        return;
    }
    let supported = enabled
        && entries
            .iter()
            .all(|entry| entry.gate.is_none() && supported(entry.op));
    if !supported {
        cuts.clear();
        for entry in entries {
            entry.report_cut = false;
        }
        return;
    }
    let mut later = Ranges::default();
    let mut written = Ranges::default();
    let mut reports = Ranges::default();
    let count = entries.len();
    let mut cut_index = cuts.len();
    for (index, entry) in entries.iter().enumerate().rev() {
        if cut_index != 0 && cuts[cut_index - 1].entry == index {
            cut_index -= 1;
            cuts[cut_index].destinations.retain(|span| {
                let start = span.buffer.address + span.offset;
                index + 1 < count && !later.overlaps(start, start + span.len)
            });
        }
        if let Some(span) = destination(entry.op) {
            let start = span.buffer.address + span.offset;
            written.gaps(start, start + span.len, |lo, hi| reports.insert(lo, hi));
        }
        buffers::visit(entry.op, |span, scope| {
            let start = span.buffer.address + span.offset;
            later.insert(start, start + span.len);
            if scope.write {
                written.insert(start, start + span.len);
            }
        });
    }
    for cut in cuts.iter_mut() {
        cut.destinations.retain(|span| {
            let start = span.buffer.address + span.offset;
            covers(&reports, start, start + span.len)
        });
        entries[cut.entry].report_cut = !cut.destinations.is_empty();
    }
    cuts.retain(|cut| !cut.destinations.is_empty());
    if cuts.len() > 1 {
        // Every earlier fragment has already proved no later touch in this
        // programme. The last selected report can release their union while
        // leaving the real suffix runnable. Do not reopen rendering or copy
        // the same sticky fault bank once per 16-byte result.
        let mut latest = cuts.pop().unwrap();
        for prior in cuts.drain(..) {
            entries[prior.entry].report_cut = false;
            latest.destinations.extend(prior.destinations);
        }
        cuts.push(latest);
    }
}

impl Program {
    pub fn has_report_destinations(&self) -> bool {
        !self
            .0
            .source
            .metadata()
            .publication
            .report_outputs
            .is_empty()
    }
}
