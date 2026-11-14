//! Carried pointer offsets follow the same current-value names as path facts.
use super::*;
use crate::interface::ScalarExpr;
use std::collections::BTreeMap;

fn rebound(origins: &Origins, replacements: &BTreeMap<usize, ScalarExpr>) -> Option<Origins> {
    if replacements.is_empty() {
        return None;
    }
    let mut result: Option<Origins> = None;
    for (origin_index, origin) in origins.0.iter().enumerate() {
        if let Some(delta) = &origin.delta {
            for (term_index, term) in delta.terms.iter().enumerate() {
                if term.contains_range()
                    && let Some(rebound) = term.rebound(replacements)
                    && rebound.runtime_identity() != term.runtime_identity()
                {
                    let changed = result.get_or_insert_with(|| origins.clone());
                    changed.0[origin_index]
                        .delta
                        .as_mut()
                        .unwrap()
                        .terms
                        .replace(term_index, rebound);
                }
            }
        }
    }
    result
}

pub(super) fn merge<const PAGES: usize, const WORDS: usize>(
    bank: &mut Bank<Origins, PAGES, WORDS>,
    incoming: &Bank<Origins, PAGES, WORDS>,
    replacements: &BTreeMap<usize, ScalarExpr>,
) -> bool {
    bank.merge(incoming, replacements.is_empty(), |a, b| {
        a.joined(rebound(b, replacements).as_ref().unwrap_or(b))
    })
}

impl State {
    pub(super) fn rebind_origins(&mut self, replacements: &BTreeMap<usize, ScalarExpr>) {
        if replacements.is_empty() {
            return;
        }
        self.origins
            .update(|_, origins| rebound(origins, replacements));
        self.uniform
            .update(|_, origins| rebound(origins, replacements));
        for bank in &mut self.carries {
            bank.update(|_, origins| rebound(origins, replacements));
        }
    }
}
