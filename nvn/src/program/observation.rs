//! Retain the exact physical effects of an admitted encoding once. Interior
//! observations consume these intervals; they never replay source effects per
//! CPU demand. Every fused tail, bound launch and private alias bridge participates.
mod reports;
use super::{Compiled, Program, buffers};
use crate::{commands::Op, hazards::Ranges};
pub(crate) use reports::Cut as ReportCut;
pub(super) use reports::{
    Outputs as ReportOutputs, Pending as PlannedReport, Selection as ReportSelection,
    entries as report_entries, nominations as report_nominations, qualify as qualify_report_cuts,
};

pub(crate) struct Effects {
    pub(crate) touches: Ranges,
    pub(crate) writes: Ranges,
    pub(crate) supported: bool,
    pub(crate) reports_supported: bool,
}

impl Effects {
    fn collect(program: &Compiled) -> Self {
        let mut effects = Self {
            touches: Ranges::default(),
            writes: Ranges::default(),
            supported: true,
            reports_supported: program.streams().all(|stream| stream.gate.is_none()),
        };
        for op in program.ops() {
            effects.reports_supported &= reports::supported(op);
            effects.supported &= !matches!(
                op,
                Op::Scene(_)
                    | Op::Timestamp(_)
                    | Op::SampleBoundary(..)
                    | Op::SampleReport(..)
                    | Op::SampleReduce(_)
            );
            if let Op::Launch(launch) = op {
                // A shared canonical-memory import needs its own CPU-store/COW
                // proof before an early read can resume that page.
                effects.supported &=
                    launch.samples.is_none() && launch.imported_readonly_storage().next().is_none();
            }
            buffers::visit(op, |span, scope| {
                let start = span.buffer.address + span.offset;
                effects.touches.insert(start, start + span.len);
                if scope.write {
                    effects.writes.insert(start, start + span.len);
                }
            });
        }
        effects
    }
}

impl Program {
    pub(crate) fn observation_effects(&self) -> &Effects {
        self.0.observation.get_or_init(|| Effects::collect(&self.0))
    }
}
