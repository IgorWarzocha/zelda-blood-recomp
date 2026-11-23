//! Rename current abstract values without equating independent phi domains.
use super::*;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// One directed CFG edge's substitutions. Keep old expressions alive for as
/// long as their addresses are keys, including while the consumer banks mutate.
#[derive(Default)]
pub(crate) struct Rebinding {
    replacements: BTreeMap<usize, (ScalarExpr, ScalarExpr)>,
    stable: HashMap<usize, (ScalarExpr, bool)>,
    rewritten: HashMap<usize, ScalarExpr>,
}

impl Rebinding {
    pub(crate) fn new(replacements: BTreeMap<usize, (ScalarExpr, ScalarExpr)>) -> Self {
        Self {
            replacements,
            ..Self::default()
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.replacements.is_empty()
    }

    pub(crate) fn apply(&mut self, value: &ScalarExpr) -> Option<ScalarExpr> {
        if self.is_empty() {
            return Some(value.clone());
        }
        let result = self.visit(value);
        // A changed Select/FirstActive or a parent carrying one gets its own
        // name per root, as before. Sharing those new nodes across distinct
        // roots would assert a correlation not justified by the old witness.
        self.rewritten.clear();
        result
    }

    fn visit(&mut self, value: &ScalarExpr) -> Option<ScalarExpr> {
        let id = value.runtime_identity();
        if let Some((_, replacement)) = self.replacements.get(&id) {
            return Some(replacement.clone());
        }
        if let Some((original, unchanged)) = self.stable.get(&id) {
            return unchanged.then(|| original.clone());
        }
        if let Some(result) = self.rewritten.get(&id) {
            return Some(result.clone());
        }
        let result = self.rebuild(value);
        match result {
            Some(result) if result != *value => {
                // The caller's original root retains this key until apply
                // clears the per-root memo.
                self.rewritten.insert(id, result.clone());
                Some(result)
            }
            Some(_) => {
                self.stable.insert(id, (value.clone(), true));
                Some(value.clone())
            }
            None => {
                // The original builder's depth/size failure is also stable
                // across roots. Consumers still choose their own fallback.
                self.stable.insert(id, (value.clone(), false));
                None
            }
        }
    }

    fn rebuild(&mut self, value: &ScalarExpr) -> Option<ScalarExpr> {
        match &*value.node() {
            Node::Binary(op, a, b) => {
                unchanged(value, [a, b], [self.visit(a)?, self.visit(b)?], |[a, b]| {
                    ScalarExpr::binary(*op, a, b)
                })
            }
            Node::Float(op, source) => {
                unchanged(value, [source], [self.visit(source)?], |[source]| {
                    ScalarExpr::unary(*op, source)
                })
            }
            Node::FirstActive { site, source } => {
                unchanged(value, [source], [self.visit(source)?], |[source]| {
                    ScalarExpr::first_active(*site, source)
                })
            }
            Node::Select { site, yes, no } => unchanged(
                value,
                [yes, no],
                [self.visit(yes)?, self.visit(no)?],
                |[yes, no]| ScalarExpr::select(*site, yes, no),
            ),
            Node::Compare { cmp, signed, a, b } => {
                unchanged(value, [a, b], [self.visit(a)?, self.visit(b)?], |[a, b]| {
                    ScalarExpr::compare(*cmp, *signed, a, b)
                })
            }
            Node::Conditional { condition, yes, no } => unchanged(
                value,
                [condition, yes, no],
                [self.visit(condition)?, self.visit(yes)?, self.visit(no)?],
                |[condition, yes, no]| ScalarExpr::conditional(condition, yes, no),
            ),
            // An envelope owns an independent value, not its source's SSA
            // value. Only an exact replacement of the envelope may rename it.
            _ => Some(value.clone()),
        }
    }
}

fn unchanged<const N: usize>(
    value: &ScalarExpr,
    before: [&ScalarExpr; N],
    after: [ScalarExpr; N],
    build: impl FnOnce([ScalarExpr; N]) -> Option<ScalarExpr>,
) -> Option<ScalarExpr> {
    // The original node already passed this constructor's simplification
    // and budget with these exact immutable children.
    if before
        .into_iter()
        .zip(&after)
        .all(|(a, b)| a.runtime_identity() == b.runtime_identity())
    {
        Some(value.clone())
    } else {
        build(after)
    }
}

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
}
