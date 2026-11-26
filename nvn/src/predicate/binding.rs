//! A physical stream either borrows a separately issued verdict or produces
//! it at its head. Both keep the same private result until device retirement.
use super::{Comparison, Gate};
use crate::{PhysicalSlice, commands::Op};
use std::sync::Arc;

#[derive(Clone)]
pub(crate) enum Binding {
    Separate(Arc<Gate>),
    Inline(Arc<Op>),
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
