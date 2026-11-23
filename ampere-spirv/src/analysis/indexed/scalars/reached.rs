//! Necessary predicates for a consumer reached through source CFG edges.
use super::*;
use crate::decode::Guard;
use std::collections::BTreeMap;

impl State {
    pub(super) fn current_values(&self) -> Snapshot {
        Snapshot {
            registers: self.registers.clone(),
            uniforms: self.uniforms.clone(),
        }
    }

    pub(super) fn rebindings_from(
        &self,
        registers: &banks::Bank<16>,
        uniforms: &banks::Bank<4>,
    ) -> Rebinding {
        rebindings(registers, uniforms, &self.registers, &self.uniforms)
    }

    pub(super) fn rebind_reached(&mut self, before: &Snapshot) -> Rebinding {
        let mut rebinding = self.rebindings_from(&before.registers, &before.uniforms);
        if !rebinding.is_empty() {
            self.reached = rebound_facts(&self.reached, &mut rebinding);
        }
        rebinding
    }

    pub(super) fn merge_reached(
        &mut self,
        other: &[ScalarExpr],
        prior: &mut Rebinding,
        incoming: &mut Rebinding,
    ) -> bool {
        if self.reached.is_empty() || other.is_empty() {
            let changed = !self.reached.is_empty();
            self.reached.clear();
            return changed;
        }
        let incoming = rebound_facts(other, incoming);
        let prior = rebound_facts(&self.reached, prior);
        let mut common: Vec<_> = prior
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
        let alternatives = residual(&prior)
            .zip(residual(&incoming))
            .and_then(|(a, b)| {
                if a.as_constant() == Some(1) || b.as_constant() == Some(1) {
                    None
                } else {
                    ScalarExpr::disjunction(a, b)
                }
            });
        // A bypass edge need not satisfy the guarded path's predicates. Keep
        // their disjunction, not the intersection or either individual path.
        // If its DAG exceeds the budget, only this refinement is forgotten.
        if let Some(alternatives) = alternatives {
            common.push(alternatives);
        }
        let changed = self.reached != common;
        self.reached = common;
        changed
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

fn rebound_facts(facts: &[ScalarExpr], rebinding: &mut Rebinding) -> Vec<ScalarExpr> {
    facts
        .iter()
        .filter_map(|fact| rebinding.apply(fact))
        .collect()
}

fn rebindings(
    old_registers: &banks::Bank<16>,
    old_uniforms: &banks::Bank<4>,
    registers: &banks::Bank<16>,
    uniforms: &banks::Bank<4>,
) -> Rebinding {
    let mut candidates = BTreeMap::<usize, Candidate>::new();
    for (old, new) in old_registers
        .differences(registers)
        .chain(old_uniforms.differences(uniforms))
    {
        if let (Some(old), Some(new)) = (old, new)
            && old.runtime_identity() != new.runtime_identity()
        {
            candidates
                .entry(old.runtime_identity())
                .or_insert(Candidate::Unseen);
        }
    }
    if candidates.is_empty() {
        return Rebinding::default();
    }
    // Unchanged pages can alias values on changed pages. The ambiguity pass
    // must still visit them before accepting any value-name substitution.
    let before = old_registers.iter().chain(old_uniforms.iter());
    let after = registers.iter().chain(uniforms.iter());
    for (old, new) in before.zip(after) {
        if let (Some(old), Some(new)) = (old, new)
            && let Some(candidate) = candidates.get_mut(&old.runtime_identity())
        {
            *candidate = match candidate {
                Candidate::Ambiguous => continue,
                Candidate::Alias(_, previous) if !previous.same_value(new) => Candidate::Ambiguous,
                // The last agreeing alias supplies the exact current name.
                Candidate::Unseen | Candidate::Alias(..) => Candidate::Alias(old, new),
            };
        }
    }
    Rebinding::new(
        candidates
            .into_iter()
            .filter_map(|(id, candidate)| match candidate {
                Candidate::Alias(old, new) if id != new.runtime_identity() => {
                    Some((id, (old.clone(), new.clone())))
                }
                _ => None,
            })
            .collect(),
    )
}

enum Candidate<'a> {
    Unseen,
    Alias(&'a ScalarExpr, &'a ScalarExpr),
    Ambiguous,
}
