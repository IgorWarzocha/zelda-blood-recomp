//! A physical stream either borrows a separately issued verdict or produces
//! it at its head. Both keep the same private result until device retirement.
use super::{Comparison, Gate};
use crate::{PhysicalSlice, commands::Op};
use std::{ops::Range, sync::Arc};

#[derive(Clone)]
pub(crate) enum Binding {
    Separate(Arc<Gate>),
    Inline(Arc<Op>),
}

#[derive(Clone)]
pub(crate) enum OpGate {
    Skip,
    Predicate(Binding),
}

/// Either no gate, one gate covering the entire source, or sorted disjoint
/// per-operation ranges inside one multi-draw source.
#[derive(Clone, Default)]
pub(crate) enum Gates {
    #[default]
    None,
    Whole(Binding),
    Ops(Arc<[(Range<usize>, OpGate)]>),
}

impl Gates {
    #[inline]
    pub(crate) fn is_some(&self) -> bool {
        !matches!(self, Self::None)
    }

    #[inline]
    pub(crate) fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }

    #[inline]
    pub(crate) fn whole_prelude(&self) -> Option<&Op> {
        match self {
            Self::Whole(binding) => binding.prelude(),
            Self::None | Self::Ops(_) => None,
        }
    }

    #[inline]
    pub(crate) fn prelude_count(&self) -> usize {
        match self {
            Self::None => 0,
            Self::Whole(binding) => usize::from(binding.prelude().is_some()),
            Self::Ops(rows) => rows
                .iter()
                .filter(|(_, gate)| matches!(gate, OpGate::Predicate(b) if b.prelude().is_some()))
                .count(),
        }
    }

    #[inline]
    pub(crate) fn is_predicated(&self, op_index: usize) -> bool {
        match self {
            Self::None => false,
            Self::Whole(_) => true,
            Self::Ops(rows) => {
                let i = rows.partition_point(|(r, _)| r.end <= op_index);
                rows.get(i).is_some_and(|(r, g)| {
                    r.contains(&op_index) && matches!(g, OpGate::Predicate(_))
                })
            }
        }
    }

    #[inline]
    pub(crate) fn is_skipped(&self, op_index: usize) -> bool {
        let Self::Ops(rows) = self else {
            return false;
        };
        let i = rows.partition_point(|(r, _)| r.end <= op_index);
        rows.get(i)
            .is_some_and(|(r, g)| r.contains(&op_index) && matches!(g, OpGate::Skip))
    }

    #[inline]
    pub(crate) fn gate_for(&self, op_index: usize) -> Option<&Gate> {
        match self {
            Self::None => None,
            Self::Whole(binding) => Some(binding.gate()),
            Self::Ops(rows) => {
                let i = rows.partition_point(|(r, _)| r.end <= op_index);
                let (r, g) = rows.get(i)?;
                if !r.contains(&op_index) {
                    return None;
                }
                match g {
                    OpGate::Predicate(binding) => Some(binding.gate()),
                    OpGate::Skip => None,
                }
            }
        }
    }

    #[inline]
    pub(crate) fn op_prelude(&self, op_index: usize) -> Option<&Op> {
        let Self::Ops(rows) = self else {
            return None;
        };
        let i = rows.partition_point(|(r, _)| r.start < op_index);
        let (r, g) = rows.get(i)?;
        if r.start != op_index {
            return None;
        }
        match g {
            OpGate::Predicate(binding) => binding.prelude(),
            OpGate::Skip => None,
        }
    }

    pub(crate) fn reads(&self) -> impl Iterator<Item = &PhysicalSlice> {
        let whole = match self {
            Self::Whole(binding) => Some(binding),
            _ => None,
        };
        let ops: &[(Range<usize>, OpGate)] = match self {
            Self::Ops(rows) => rows,
            _ => &[],
        };
        whole
            .into_iter()
            .flat_map(Binding::reads)
            .chain(ops.iter().filter_map(|(_, g)| match g {
                OpGate::Predicate(b) => Some(b),
                OpGate::Skip => None,
            }).flat_map(Binding::reads))
    }
}

impl Binding {
    pub(crate) fn inline(comparison: Arc<Comparison>) -> Self {
        Self::Inline(Arc::new(Op::Compare(comparison)))
    }

    pub(crate) fn gate(&self) -> &Gate {
        match self {
            Self::Separate(gate) => gate,
            Self::Inline(op) => comparison(op).gate(),
        }
    }

    pub(crate) fn prelude(&self) -> Option<&Op> {
        match self {
            Self::Separate(_) => None,
            Self::Inline(op) => Some(op),
        }
    }

    pub(crate) fn reads(&self) -> impl Iterator<Item = &PhysicalSlice> {
        self.prelude()
            .into_iter()
            .flat_map(|op| comparison(op).reads.iter().flatten())
    }
}

fn comparison(op: &Op) -> &Comparison {
    let Op::Compare(comparison) = op else {
        unreachable!("predicate binding owns a comparison")
    };
    comparison
}

impl crate::Device {
    /// Attach per-op predicates (inline compares, separate prelude compares, or
    /// CPU-resolved Run/Skip decisions) onto one multi-operation Program.
    pub fn predicate_program_batch(
        &mut self,
        draw: super::PredicateDraw,
        entries: Vec<(Range<usize>, super::OpPredicate)>,
        mut lineage: impl FnMut(u64) -> super::PredicateLineage,
    ) -> Result<(crate::Program, Vec<crate::Program>), crate::Error> {
        let mut op_gates = Vec::with_capacity(entries.len());
        let mut preludes = Vec::new();
        for (range, pred) in entries {
            match pred {
                super::OpPredicate::Run => {}
                super::OpPredicate::Skip => op_gates.push((range, OpGate::Skip)),
                super::OpPredicate::Device {
                    operands,
                    not_equal,
                    guest_address,
                    inline,
                } => {
                    let comparison = self.draw_comparison(
                        &draw,
                        operands,
                        not_equal,
                        guest_address,
                        || lineage(guest_address),
                        inline,
                    )?;
                    if inline {
                        op_gates.push((range, OpGate::Predicate(Binding::inline(comparison))));
                    } else {
                        let mut recording = self.begin_recording();
                        self.record(&mut recording, |r| {
                            let result = PhysicalSlice::private(comparison.result().clone(), true);
                            r.attach(&result, false, true, false)?;
                            for read in comparison.reads.iter().flatten() {
                                r.attach(read, true, false, false)?;
                            }
                            r.ops.push(Op::Compare(comparison.clone()));
                            Ok(())
                        })?;
                        preludes.push(self.finish_linkable(recording)?);
                        let super::ResultOwner::Split(gate) = &comparison.gate else {
                            unreachable!("standalone compare must retain an independent gate")
                        };
                        op_gates.push((range, OpGate::Predicate(Binding::Separate(gate.clone()))));
                    }
                }
            }
        }
        let gates = if op_gates.is_empty() {
            Gates::None
        } else {
            Gates::Ops(Arc::from(op_gates))
        };
        Ok((draw.with_gpu_gates(gates), preludes))
    }
}
