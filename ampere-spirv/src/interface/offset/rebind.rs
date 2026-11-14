//! Rename current abstract values without equating independent phi domains.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

impl ScalarExpr {
    /// Canonical path union makes repeated incoming edges idempotent. Equality
    /// here includes each independent range/choice witness, never just bounds.
    pub fn disjunction(a: Self, b: Self) -> Option<Self> {
        fn clauses(value: ScalarExpr, result: &mut BTreeSet<ScalarExpr>) {
            let node = value.node();
            if let Node::Binary(ScalarOp::Or, a, b) = &*node {
                clauses(a.clone(), result);
                clauses(b.clone(), result);
            } else {
                drop(node);
                result.insert(value);
            }
        }
        let mut terms = BTreeSet::new();
        clauses(a, &mut terms);
        clauses(b, &mut terms);
        if terms.iter().any(|v| v.as_constant() == Some(1)) {
            return Some(Self::constant(1));
        }
        terms
            .into_iter()
            .try_fold(Self::constant(0), |a, b| Self::binary(ScalarOp::Or, a, b))
    }

    /// Rebind exact immutable value witnesses when a CFG state freshens or
    /// joins its current registers. Unmatched historical values stay distinct.
    pub fn rebound(&self, replacements: &BTreeMap<usize, Self>) -> Option<Self> {
        if replacements.is_empty() {
            return Some(self.clone());
        }
        fn visit(
            value: &ScalarExpr,
            replacements: &BTreeMap<usize, ScalarExpr>,
            memo: &mut BTreeMap<usize, ScalarExpr>,
        ) -> Option<ScalarExpr> {
            let id = value.runtime_identity();
            if let Some(value) = replacements.get(&id).or_else(|| memo.get(&id)) {
                return Some(value.clone());
            }
            let mut child = |source: &ScalarExpr| visit(source, replacements, memo);
            let result = match &*value.node() {
                Node::Binary(op, a, b) => ScalarExpr::binary(*op, child(a)?, child(b)?),
                Node::Float(op, source) => ScalarExpr::unary(*op, child(source)?),
                Node::FirstActive { site, source } => {
                    ScalarExpr::first_active(*site, child(source)?)
                }
                Node::Select { site, yes, no } => {
                    ScalarExpr::select(*site, child(yes)?, child(no)?)
                }
                Node::Compare { cmp, signed, a, b } => {
                    ScalarExpr::compare(*cmp, *signed, child(a)?, child(b)?)
                }
                Node::Conditional { condition, yes, no } => {
                    ScalarExpr::conditional(child(condition)?, child(yes)?, child(no)?)
                }
                // An envelope is an independent value, not its source's SSA
                // value. Only an exact replacement of the envelope may rename it.
                _ => Some(value.clone()),
            }?;
            // Preserve node identity when no descendant changed. This matters
            // for independent selected-lane and predicate-choice variables.
            let result = if result == *value {
                value.clone()
            } else {
                result
            };
            memo.insert(id, result.clone());
            Some(result)
        }
        visit(self, replacements, &mut BTreeMap::new())
    }
}
