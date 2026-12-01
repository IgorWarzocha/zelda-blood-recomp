//! Retain the complete blocked publication interval at its last raw consumer.
//! Original source indices carry immutable allocation identity through caching.
use super::super::{
    Compiled, Program, Source, buffers, outputs,
    stream::{Entry, Stream},
};
use super::outputs::Outputs;
use crate::{PhysicalSlice, allocation::Span, commands::Op, hazards::Ranges};
use std::sync::Arc;

/// All fields describe operands of the same retained immutable Source. No
/// historical physical owner or address-only identity enters the encoding key.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(in crate::program) struct Selection {
    pub(super) after: usize,
    pub(super) allocation: usize,
    pub(super) offset: u64,
    pub(super) len: u64,
}

impl Selection {
    fn destination(&self, source: &Source) -> Span {
        source
            .metadata()
            .publication
            .report_outputs
            .get()
            .expect("nominated source outputs")
            .destination(self)
    }
}

pub(in crate::program) struct Pending {
    pub entry: usize,
    destinations: Vec<Span>,
}

impl Pending {
    pub fn observes(&self, outputs: &outputs::Pending) -> bool {
        outputs.observes(&self.destinations)
    }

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

/// A complete required fragment gets one cut after its last access. The
/// original allocation survives with Source, excluding recycled-pointer keys.
pub(in crate::program) fn nominations(
    program: &Compiled,
    demands: &[PhysicalSlice],
) -> Box<[Selection]> {
    if demands.is_empty() || !program.tail.is_empty() {
        return Box::default();
    }
    let source = &program.source;
    let writers = &source.metadata().publication.raw_writers;
    if writers.is_empty()
        || !demands
            .iter()
            .any(|demand| writers.overlaps(demand.address(), demand.address() + demand.size()))
    {
        return Box::default();
    }
    let outputs = source
        .metadata()
        .publication
        .report_outputs
        .get_or_init(|| Outputs::new(source));
    let mut selected = demands
        .iter()
        .filter_map(|demand| outputs.select(&demand.span))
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
        for entry in stream.positioned() {
            let mut destinations = Vec::new();
            if let Some(index) = entry.original {
                while selected.next_if(|cut| cut.after < index).is_some() {}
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
                op: entry.op,
                gate: entry.gate,
                report_cut,
            });
        }
    }
    (entries, cuts)
}

/// One reverse walk proves complete raw-writer coverage and no later touch.
/// Bound launches, alias bridges and fused tails participate. The release does
/// not predict shader values or treat possible writes as complete overwrites.
pub(in crate::program) fn qualify(
    entries: &mut [Entry<'_>],
    cuts: &mut Vec<Pending>,
    enabled: bool,
) {
    if cuts.is_empty() {
        return;
    }
    let supported = enabled && entries.iter().all(|entry| supported(entry.op));
    if !supported {
        cuts.clear();
        for entry in entries {
            entry.report_cut = false;
        }
        return;
    }
    let mut demanded = Ranges::default();
    for span in cuts.iter().flat_map(|cut| &cut.destinations) {
        let start = span.buffer.address + span.offset;
        demanded.insert(start, start + span.len);
    }
    let mut missing = Ranges::default();
    for range in demanded.ranges() {
        missing.insert(range.start, range.end);
    }
    let mut later = Ranges::default();
    let count = entries.len();
    let mut cut_index = cuts.len();
    for (index, entry) in entries.iter().enumerate().rev() {
        if cut_index != 0 && cuts[cut_index - 1].entry == index {
            cut_index -= 1;
            cuts[cut_index].destinations.retain(|span| {
                let start = span.buffer.address + span.offset;
                // A terminal access already has a command boundary. The
                // submission owner can release there if later programmes exist.
                index + 1 < count && !later.overlaps(start, start + span.len)
            });
        }
        if cut_index == 0 && missing.is_empty() {
            break;
        }
        buffers::visit(entry.op, |span, scope| {
            let start = span.buffer.address + span.offset;
            let end = start + span.len;
            if cut_index != 0 {
                demanded.intersections(start, end, |lo, hi| later.insert(lo, hi));
            }
            if scope.write {
                missing.remove(start, end);
            }
        });
    }
    for cut in cuts.iter_mut() {
        cut.destinations.retain(|span| {
            let start = span.buffer.address + span.offset;
            !missing.overlaps(start, start + span.len)
        });
        entries[cut.entry].report_cut = !cut.destinations.is_empty();
    }
    cuts.retain(|cut| !cut.destinations.is_empty());
    if cuts.len() > 1 {
        // Every earlier fragment has already proved no later touch in this
        // programme. The last selected access can release their union while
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
    pub fn has_observation_writes(&self) -> bool {
        !self.0.source.metadata().publication.raw_writers.is_empty()
    }
}
