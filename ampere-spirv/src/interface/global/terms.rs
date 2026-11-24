//! Shared immutable scalar terms, detached only by source-analysis writers.
use super::ScalarExpr;
use std::{collections::HashSet, mem::size_of, ops::Index, sync::Arc};

#[derive(Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub struct ScalarTerms(Option<Arc<Vec<Term>>>);

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
struct Term {
    value: ScalarExpr,
    scale: u32,
}

impl Index<usize> for ScalarTerms {
    type Output = ScalarExpr;

    fn index(&self, index: usize) -> &Self::Output {
        &self.rows()[index].value
    }
}

impl ScalarTerms {
    fn rows(&self) -> &[Term] {
        self.0.as_deref().map_or(&[], Vec::as_slice)
    }

    pub fn len(&self) -> usize {
        self.rows().len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows().is_empty()
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = &ScalarExpr> {
        self.rows().iter().map(|term| &term.value)
    }

    pub(super) fn scaled(&self) -> impl Iterator<Item = (&ScalarExpr, u32)> {
        self.rows().iter().map(|term| (&term.value, term.scale))
    }

    pub(crate) fn push(&mut self, value: ScalarExpr, scale: u32) {
        let term = Term { value, scale };
        if let Some(terms) = &mut self.0 {
            Arc::make_mut(terms).push(term);
        } else {
            self.0 = Some(Arc::new(vec![term]));
        }
    }

    pub(crate) fn replace(&mut self, index: usize, term: ScalarExpr) {
        Arc::make_mut(self.0.as_mut().expect("nonempty scalar terms"))[index].value = term;
    }

    pub(crate) fn retained_bytes(&self, visited: &mut HashSet<usize>) -> usize {
        let Some(terms) = &self.0 else {
            return 0;
        };
        if !visited.insert(Arc::as_ptr(terms) as usize) {
            return 0;
        }
        (size_of::<Vec<Term>>() + 2 * size_of::<usize>())
            .saturating_add(terms.capacity().saturating_mul(size_of::<Term>()))
    }
}
