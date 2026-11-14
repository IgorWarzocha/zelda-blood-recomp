//! Shared immutable scalar terms, detached only by source-analysis writers.
use super::ScalarExpr;
use std::{collections::HashSet, mem::size_of, ops::Deref, sync::Arc};

#[derive(Clone, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub struct ScalarTerms(Option<Arc<Vec<ScalarExpr>>>);

impl Deref for ScalarTerms {
    type Target = [ScalarExpr];

    fn deref(&self) -> &Self::Target {
        self.0.as_deref().map_or(&[], Vec::as_slice)
    }
}

impl ScalarTerms {
    pub(crate) fn push(&mut self, term: ScalarExpr) {
        if let Some(terms) = &mut self.0 {
            Arc::make_mut(terms).push(term);
        } else {
            self.0 = Some(Arc::new(vec![term]));
        }
    }

    pub(crate) fn replace(&mut self, index: usize, term: ScalarExpr) {
        Arc::make_mut(self.0.as_mut().expect("nonempty scalar terms"))[index] = term;
    }

    pub(crate) fn retained_bytes(&self, visited: &mut HashSet<usize>) -> usize {
        let Some(terms) = &self.0 else {
            return 0;
        };
        if !visited.insert(Arc::as_ptr(terms) as usize) {
            return 0;
        }
        (size_of::<Vec<ScalarExpr>>() + 2 * size_of::<usize>())
            .saturating_add(terms.capacity().saturating_mul(size_of::<ScalarExpr>()))
    }
}
