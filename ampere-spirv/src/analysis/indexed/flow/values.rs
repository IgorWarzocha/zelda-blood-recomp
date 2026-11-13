//! Carried pointer offsets follow the same current-value names as path facts.
use super::*;
use crate::interface::ScalarExpr;
use std::collections::BTreeMap;

pub(super) fn rebind(origins: &mut Origins, replacements: &BTreeMap<usize, ScalarExpr>) {
    if replacements.is_empty() {
        return;
    }
    for origin in &mut origins.0 {
        if let Some(delta) = &mut origin.delta {
            for term in &mut delta.terms {
                if term.contains_range()
                    && let Some(rebound) = term.rebound(replacements)
                {
                    *term = rebound;
                }
            }
        }
    }
}

impl State {
    pub(super) fn rebind_origins(&mut self, replacements: &BTreeMap<usize, ScalarExpr>) {
        if replacements.is_empty() {
            return;
        }
        for origins in self
            .origins
            .iter_mut()
            .chain(&mut self.uniform)
            .chain(self.carries.iter_mut().flatten())
        {
            rebind(origins, replacements);
        }
    }
}
