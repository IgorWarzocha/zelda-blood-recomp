//! A physical stream either borrows a separately issued verdict or produces
//! it at its head. Both keep the same private result until device retirement.
use super::{Comparison, Gate};
use crate::{PhysicalSlice, commands::Op};
use std::{ops::Range, sync::Arc};

#[derive(Clone)]
pub(crate) enum Binding {
    Skip,
    Separate(Arc<Gate>),
    Inline(Arc<Op>),
}

/// Either no gate, one gate covering the entire source, or sorted disjoint
/// per-operation ranges inside one multi-draw source.
#[derive(Clone, Default)]
pub(crate) enum Gates {
    #[default]
    None,
    Whole(Binding),
    Ops(Arc<[(Range<usize>, Binding)]>),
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
                .filter(|(_, binding)| binding.prelude().is_some())
                .count(),
        }
    }

    #[inline]
    pub(crate) fn skipped_count(&self) -> usize {
        match self {
            Self::None | Self::Whole(_) => 0,
            Self::Ops(rows) => rows
                .iter()
                .filter(|(_, binding)| matches!(binding, Binding::Skip))
                .map(|(range, _)| range.len())
                .sum(),
        }
    }

    #[inline]
    pub(crate) fn is_predicated(&self, op_index: usize) -> bool {
        let rows = self.operations();
        let i = rows.partition_point(|(r, _)| r.end <= op_index);
        match rows.get(i) {
            Some((r, _)) if r.contains(&op_index) => true,
            _ => self.whole_gate().is_some(),
        }
    }

    #[inline]
    pub(crate) fn is_skipped(&self, op_index: usize) -> bool {
        let rows = self.operations();
        if rows.is_empty() {
            return false;
        }
        let i = rows.partition_point(|(r, _)| r.end <= op_index);
        matches!(rows.get(i), Some((r, Binding::Skip)) if r.contains(&op_index))
    }

    #[inline]
    pub(crate) fn whole_gate(&self) -> Option<&Gate> {
        match self {
            Self::Whole(binding) => binding.gate(),
            Self::None | Self::Ops(_) => None,
        }
    }

    #[inline]
    pub(crate) fn operations(&self) -> &[(Range<usize>, Binding)] {
        match self {
            Self::Ops(rows) => rows,
            Self::None | Self::Whole(_) => &[],
        }
    }

    pub(crate) fn reads(&self) -> impl Iterator<Item = &PhysicalSlice> {
        let whole = match self {
            Self::Whole(binding) => Some(binding),
            _ => None,
        };
        whole.into_iter().flat_map(Binding::reads).chain(
            self.operations()
                .iter()
                .map(|(_, binding)| binding)
                .flat_map(Binding::reads),
        )
    }
}

impl Binding {
    pub(crate) fn inline(comparison: Arc<Comparison>) -> Self {
        Self::Inline(Arc::new(Op::Compare(comparison)))
    }

    pub(crate) fn gate(&self) -> Option<&Gate> {
        match self {
            Self::Skip => None,
            Self::Separate(gate) => Some(gate),
            Self::Inline(op) => Some(comparison(op).gate()),
        }
    }

    pub(crate) fn prelude(&self) -> Option<&Op> {
        match self {
            Self::Skip | Self::Separate(_) => None,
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
    /// Attach per-op predicates to an already selected and qualified source.
    pub fn predicate_program_batch(
        &mut self,
        draw: super::PredicateDraw,
        entries: Vec<(Range<usize>, super::OpPredicate)>,
        mut lineage: impl FnMut(u64) -> super::PredicateLineage,
    ) -> Result<(crate::Program, Vec<crate::Program>), crate::Error> {
        let mut op_gates = Vec::with_capacity(entries.len());
        let mut preludes = Vec::new();
        let mut prior_end = 0;
        for (range, pred) in entries {
            if range.is_empty()
                || range.start < prior_end
                || range.end > draw.original.native_commands()
            {
                return Err(crate::Error::Invalid(
                    "invalid operation-local predicate ranges",
                ));
            }
            prior_end = range.end;
            match pred {
                super::OpPredicate::Run => {}
                super::OpPredicate::Skip => {
                    op_gates.push((range, Binding::Skip));
                }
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
                        op_gates.push((range, Binding::inline(comparison)));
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
                        op_gates.push((range, Binding::Separate(gate.clone())));
                    }
                }
            }
        }
        if op_gates.is_empty() && draw.launches.is_empty() {
            return Ok((draw.original, preludes));
        }
        let gates = if op_gates.is_empty() {
            Gates::None
        } else {
            Gates::Ops(Arc::from(op_gates))
        };
        Ok((draw.with_gpu_gates(gates), preludes))
    }
}
