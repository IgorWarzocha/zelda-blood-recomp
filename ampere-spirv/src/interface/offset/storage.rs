//! Independent numeric domains stay inline; other expressions share DAG nodes.
use super::{Node, ScalarExpr, range::RangeValue};
use std::{
    borrow::Cow,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Storage {
    Shared(Arc<Node>),
    Range { min: u32, max: u32, identity: usize },
}

// Node pointers are aligned and therefore even. Odd, never-recycled tokens
// name inline domains without allocating a separate identity witness.
pub(super) fn fresh_identity() -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(2))
        .expect("scalar domain identity exhausted")
}

impl ScalarExpr {
    pub(super) fn leaf(node: Node) -> Self {
        Self {
            node: Storage::Shared(Arc::new(node)),
            depth: 1,
            nodes: 1,
        }
    }

    pub(super) fn node(&self) -> Cow<'_, Node> {
        match &self.node {
            Storage::Shared(node) => Cow::Borrowed(node),
            Storage::Range { min, max, identity } => Cow::Owned(Node::Range(RangeValue {
                min: *min,
                max: *max,
                source: None,
                identity: *identity,
            })),
        }
    }

    /// Process-local immutable value identity. Retain this expression while
    /// using the token; shared DAG addresses may be reused after their last drop.
    pub fn runtime_identity(&self) -> usize {
        match &self.node {
            Storage::Shared(node) => Arc::as_ptr(node) as usize,
            Storage::Range { identity, .. } => *identity,
        }
    }
}
