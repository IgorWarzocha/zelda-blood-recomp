//! Necessary predicates for a consumer reached through source CFG edges.
use super::*;
use crate::decode::Guard;
use std::collections::{BTreeMap, BTreeSet};

impl State {
    pub(in super::super) fn current_values(&self) -> Vec<Value> {
        self.registers
            .iter()
            .chain(&self.uniforms)
            .cloned()
            .collect()
    }

    pub(in super::super) fn value_rebindings(
        &self,
        before: &[Value],
    ) -> BTreeMap<usize, ScalarExpr> {
        rebindings(before, &self.current_values())
    }

    pub(super) fn rebind_reached(&mut self, before: &[Value]) {
        if !self.reached.is_empty() {
            self.reached = rebound_facts(&self.reached, before, &self.current_values());
        }
    }

    pub(super) fn merge_reached(&mut self, before: &[Value], other: &Self) {
        if self.reached.is_empty() || other.reached.is_empty() {
            self.reached.clear();
            return;
        }
        let current = self.current_values();
        let incoming = rebound_facts(&other.reached, &other.current_values(), &current);
        self.reached = rebound_facts(&self.reached, before, &current);
        let common: Vec<_> = self
            .reached
            .iter()
            .filter(|fact| incoming.contains(fact))
            .cloned()
            .collect();
        let residual = |facts: &[ScalarExpr]| {
            facts
                .iter()
                .filter(|fact| !common.contains(fact))
                .cloned()
                .try_fold(ScalarExpr::constant(1), |a, b| {
                    if a.as_constant() == Some(1) {
                        Some(b)
                    } else {
                        ScalarExpr::binary(ScalarOp::And, a, b)
                    }
                })
        };
        let alternatives = residual(&self.reached)
            .zip(residual(&incoming))
            .and_then(|(a, b)| {
                if a.as_constant() == Some(1) || b.as_constant() == Some(1) {
                    None
                } else {
                    ScalarExpr::disjunction(a, b)
                }
            });
        self.reached = common;
        // A bypass edge need not satisfy the guarded path's predicates. Keep
        // their disjunction, not the intersection or either individual path.
        // If its DAG exceeds the budget, only this refinement is forgotten.
        if let Some(alternatives) = alternatives {
            self.reached.push(alternatives);
        }
    }

    pub(super) fn assume_reached(&mut self, condition: ScalarExpr, truth: bool) {
        let condition = if truth {
            Some(condition)
        } else {
            ScalarExpr::binary(ScalarOp::Xor, condition, ScalarExpr::constant(1))
        };
        if let Some(condition) = condition
            && condition.as_constant() != Some(1)
            && self.reached.len() < 64
            && !self.reached.contains(&condition)
        {
            // Forget additional facts at the expression budget, not accesses.
            self.reached.push(condition);
        }
    }

    pub(in super::super) fn consumer_term(&self, value: ScalarExpr, guard: Guard) -> ScalarExpr {
        let mut value = value;
        for condition in self
            .reached
            .iter()
            .rev()
            .cloned()
            .chain(self.predicate(guard))
        {
            if let Some(filtered) =
                ScalarExpr::conditional(condition, value.clone(), ScalarExpr::constant(0))
            {
                // Zero is an extra abstract displacement on an inactive point;
                // it never authorizes a dropped memory operation or a clipped
                // allocation. The original value remains on every reached point.
                value = filtered;
            }
        }
        value
    }
}

fn rebound_facts(facts: &[ScalarExpr], before: &[Value], after: &[Value]) -> Vec<ScalarExpr> {
    let replacements = rebindings(before, after);
    facts
        .iter()
        .filter_map(|fact| fact.rebound(&replacements))
        .collect()
}

fn rebindings(before: &[Value], after: &[Value]) -> BTreeMap<usize, ScalarExpr> {
    let mut replacements = BTreeMap::<usize, ScalarExpr>::new();
    let mut ambiguous = BTreeSet::new();
    for (old, new) in before.iter().zip(after) {
        if let (Some(old), Some(new)) = (old, new) {
            let id = old.runtime_identity();
            if let Some(previous) = replacements.get(&id)
                && !previous.same_value(new)
            {
                ambiguous.insert(id);
            }
            replacements.insert(id, new.clone());
        }
    }
    for id in ambiguous {
        replacements.remove(&id);
    }
    replacements.retain(|id, value| *id != value.runtime_identity());
    replacements
}
