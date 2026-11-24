//! A report cut is nominated by an existing blocked observer, then qualified
//! against the actual ordered operands and retained at its recorded command.
use super::super::{Compiled, Program, buffers, regions::Entry};
use crate::{PhysicalSlice, allocation::Span, commands::Op, hazards::Ranges};
use std::sync::Arc;

pub(crate) struct Cut {
    pub(crate) after_command: usize,
    destination: Span,
}

impl Cut {
    pub(in crate::program) fn recorded(op: &Op, after_command: usize) -> Option<Self> {
        Some(Self {
            after_command,
            destination: destination(op)?.clone(),
        })
    }

    pub(crate) fn covers(&self, slice: &PhysicalSlice) -> bool {
        contains(&self.destination, &slice.span)
    }
}

fn contains(slice: &Span, span: &Span) -> bool {
    Arc::ptr_eq(&slice.buffer, &span.buffer)
        && slice.offset <= span.offset
        && span.offset + span.len <= slice.offset + slice.len
}

fn destination(op: &Op) -> Option<&Span> {
    match op {
        Op::Timestamp(report) | Op::SampleReport(_, report) if report.dst.len == 16 => {
            Some(&report.dst)
        }
        _ => None,
    }
}

/// These indices belong to this immutable original source, not to a lookup by
/// current address. Material/bridge selections are qualified again after linking.
pub(in crate::program) fn nominations(
    program: &Compiled,
    demands: &[PhysicalSlice],
) -> Box<[usize]> {
    if demands.is_empty() || program.gate.is_some() || !program.tail.is_empty() {
        return Box::default();
    }
    program
        .source
        .metadata()
        .publication
        .report_outputs
        .iter()
        .filter_map(|&index| {
            let span = destination(&program.source.ops[index])?;
            demands
                .iter()
                .any(|slice| contains(&slice.span, span))
                .then_some(index)
        })
        .collect()
}

pub(in crate::program) fn supported(op: &Op) -> bool {
    match op {
        Op::Scene(_) => false,
        Op::Launch(launch) => launch.imported_readonly_storage().next().is_none(),
        _ => true,
    }
}

/// One reverse walk of the actual linked stream proves the destination has no
/// later consumer, writer or alias bridge in this physical programme. Submission
/// still checks every later physical programme, including query companions.
pub(in crate::program) fn qualify(entries: &mut [Entry<'_>], enabled: bool) {
    if !entries.iter().any(|entry| entry.report_cut) {
        return;
    }
    let supported = enabled
        && entries
            .iter()
            .all(|entry| entry.gate.is_none() && supported(entry.op));
    let mut later = Ranges::default();
    let count = entries.len();
    for (index, entry) in entries.iter_mut().enumerate().rev() {
        entry.report_cut &= supported
            && index + 1 < count
            && destination(entry.op).is_some_and(|span| {
                let start = span.buffer.address + span.offset;
                !later.overlaps(start, start + span.len)
            });
        if supported {
            buffers::visit(entry.op, |span, _| {
                let start = span.buffer.address + span.offset;
                later.insert(start, start + span.len);
            });
        }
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
