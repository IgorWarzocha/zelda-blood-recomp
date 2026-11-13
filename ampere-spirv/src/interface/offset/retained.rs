//! Account immutable DAG ownership without counting shared subexpressions twice.
use super::{Node, ScalarExpr};
use std::{collections::HashSet, mem::size_of};

impl ScalarExpr {
    pub(crate) fn retained_bytes(&self, visited: &mut HashSet<usize>) -> usize {
        if !visited.insert(self.runtime_identity()) {
            return 0;
        }
        let mut pending = vec![self];
        let mut bytes = 0usize;
        // Requested allocation sizes plus Arc counters, not process RSS or
        // allocator bookkeeping. A shared range identity may be overcounted.
        while let Some(expression) = pending.pop() {
            bytes = bytes.saturating_add(size_of::<Node>() + 2 * size_of::<usize>());
            let children = match &*expression.node {
                Node::Range(range) => {
                    // The independent envelope also owns its Arc<()> identity.
                    bytes = bytes.saturating_add(2 * size_of::<usize>());
                    [range.source.as_ref(), None, None]
                }
                Node::Binary(_, a, b) | Node::Compare { a, b, .. } => [Some(a), Some(b), None],
                Node::Float(_, source) | Node::FirstActive { source, .. } => {
                    [Some(source), None, None]
                }
                Node::Select { yes, no, .. } => [Some(yes), Some(no), None],
                Node::Conditional { condition, yes, no } => [Some(condition), Some(yes), Some(no)],
                Node::Constant(_) | Node::Cbuf { .. } | Node::Builtin(_) => [None; 3],
            };
            for child in children.into_iter().flatten() {
                if visited.insert(child.runtime_identity()) {
                    pending.push(child);
                }
            }
        }
        bytes
    }
}
