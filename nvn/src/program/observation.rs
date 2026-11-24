//! Retain the exact physical effects of an admitted encoding once. Interior
//! observations consume these intervals; they never replay source effects per
//! CPU demand. Every fused tail, bound launch and private alias bridge participates.
mod outputs;
mod reports;
use super::{Compiled, Program, buffers};
use crate::hazards::Ranges;
pub(super) use outputs::Outputs as ReportOutputs;
pub(crate) use reports::Cut as ReportCut;
pub(super) use reports::{
    Pending as PlannedReport, Selection as ReportSelection, entries as report_entries,
    nominations as report_nominations, qualify as qualify_report_cuts,
};

pub(crate) struct Effects {
    pub(crate) touches: Ranges,
    pub(crate) writes: Ranges,
    pub(crate) supported: bool,
}

impl Effects {
    fn collect(program: &Compiled) -> Self {
        let mut effects = Self {
            touches: Ranges::default(),
            writes: Ranges::default(),
            supported: true,
        };
        for op in program.ops() {
            effects.supported &= reports::supported(op);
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
