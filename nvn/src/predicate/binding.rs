//! A physical stream borrows the verdict of the original ordered setter.
use super::Gate;
use std::{ops::Range, sync::Arc};

impl super::PredicateVerdict {
    pub fn gate(&self, draw: super::PredicateDraw) -> Result<crate::Program, crate::Error> {
        self.check_draw(&draw)?;
        Ok(draw.with_gpu_gate(self.0.clone()))
    }

    pub fn gate_ranges(
        &self,
        draw: super::PredicateDraw,
        ranges: impl IntoIterator<Item = Range<usize>>,
    ) -> Result<crate::Program, crate::Error> {
        draw.gate_verdicts(ranges.into_iter().map(|range| (range, self.clone())))
    }

    fn check_draw(&self, draw: &super::PredicateDraw) -> Result<(), crate::Error> {
        if !Arc::ptr_eq(&self.0.engine.ctx, &draw.original.0.ctx) {
            return Err(crate::Error::WrongDevice);
        }
        Ok(())
    }
}

impl super::PredicateDraw {
    pub fn gate_verdicts(
        self,
        verdicts: impl IntoIterator<Item = (Range<usize>, super::PredicateVerdict)>,
    ) -> Result<crate::Program, crate::Error> {
        let mut prior_end = 0;
        let mut gates = Vec::new();
        for (range, verdict) in verdicts {
            verdict.check_draw(&self)?;
            if range.is_empty()
                || range.start < prior_end
                || range.end > self.original.native_commands()
            {
                return Err(crate::Error::Invalid(
                    "invalid operation-local predicate ranges",
                ));
            }
            prior_end = range.end;
            gates.push((range, verdict.0));
        }
        let gates = if gates.is_empty() {
            Gates::None
        } else {
            Gates::Ops(gates.into())
        };
        Ok(self.with_gpu_gates(gates))
    }
}

pub(crate) type Binding = Arc<Gate>;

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
    pub(crate) fn is_predicated(&self, op_index: usize) -> bool {
        self.gate_for(op_index).is_some()
    }

    #[inline]
    pub(crate) fn whole_gate(&self) -> Option<&Gate> {
        match self {
            Self::Whole(binding) => Some(binding.as_ref()),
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

    #[inline]
    fn gate_for(&self, op_index: usize) -> Option<&Gate> {
        let rows = self.operations();
        let i = rows.partition_point(|(r, _)| r.end <= op_index);
        match rows.get(i) {
            Some((r, binding)) if r.contains(&op_index) => Some(binding.as_ref()),
            _ => self.whole_gate(),
        }
    }
}
