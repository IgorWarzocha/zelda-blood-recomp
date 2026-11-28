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
    pub(crate) support: PointSupport,
}

#[derive(PartialEq, Eq, PartialOrd, Ord, Clone, Copy)]
pub(crate) enum PointSupport {
    Exact,
    Scene,
    Opaque,
}

impl Effects {
    fn collect(program: &Compiled) -> Self {
        let mut effects = Self {
            touches: Ranges::default(),
            writes: Ranges::default(),
            support: PointSupport::Exact,
        };
        for op in program.ops() {
            if !reports::supported(op) {
                effects.support = effects.support.max(match op {
                    crate::commands::Op::Scene(_) => PointSupport::Scene,
                    _ => PointSupport::Opaque,
                });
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

    pub(crate) fn cached_observation_effects(&self) -> Option<&Effects> {
        self.0.observation.get()
    }

    /// An unmodified fragment has no physical interleaving to reconstruct.
    /// Linked fragments still visit the exact replacements, bridges and
    /// predicate preludes from the command encoder.
    pub(crate) fn visit_observation_buffers(&self, mut visit: impl FnMut(u64, u64, bool)) -> bool {
        let mut op = |op: &crate::commands::Op| {
            if !super::observation_supported(op) {
                return None;
            }
            super::visit_buffers(op, |span, scope| {
                let start = span.buffer.address + span.offset;
                visit(start, start + span.len, scope.write);
            });
            Some(())
        };
        self.0
            .streams()
            .try_for_each(|stream| {
                if stream.bridges.is_empty() && stream.launches.is_empty() && stream.gate.is_none()
                {
                    stream.source.ops.iter().try_for_each(&mut op)
                } else {
                    stream.ops().try_for_each(&mut op)
                }
            })
            .is_some()
    }
}

pub(crate) fn observation_supported(op: &crate::commands::Op) -> bool {
    reports::supported(op)
}

pub(crate) fn visit_buffers(
    op: &crate::commands::Op,
    visit: impl FnMut(&crate::allocation::Span, crate::hazards::Scope),
) {
    buffers::visit(op, visit);
}
