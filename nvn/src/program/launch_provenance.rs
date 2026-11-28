//! Lend the accepted program's exact source positions, including late binds.
use super::{Op, Program};
use crate::{Submission, execute::plan::provenance};

#[inline]
pub(crate) fn accepted(receipt: &Submission, programs: &[Program]) {
    if provenance::enabled() {
        visit_accepted(receipt, programs);
    }
}

#[cold]
fn visit_accepted(receipt: &Submission, programs: &[Program]) {
    let occurrences = programs.iter().enumerate().flat_map(|(program, p)| {
        p.0.streams()
            .enumerate()
            .flat_map(move |(stream, fragment)| {
                fragment
                    .positioned()
                    .filter_map(move |entry| match entry.op {
                        Op::Launch(launch) => Some(provenance::Occurrence {
                            launch,
                            source: fragment.source.identity,
                            op: entry.original?,
                            program,
                            stream,
                            gated: fragment.gate.is_some(),
                        }),
                        _ => None,
                    })
            })
    });
    provenance::accepted(receipt, occurrences);
}
