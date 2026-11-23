//! Independent numeric domains stay inline; other expressions share DAG nodes.
use super::{Node, ScalarBuiltin, ScalarExpr, VARYING, range::RangeValue};
use std::{
    borrow::Cow,
    cell::Cell,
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
// name inline domains without allocating a separate identity witness. Reserve
// disjoint blocks per thread: independent analysis workers create many names,
// but no expression or alias may share one merely to avoid the global atomic.
pub(super) fn fresh_identity() -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    const BLOCK: usize = 4096 * 2;
    thread_local! {
        static LOCAL: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
    }
    LOCAL.with(|local| {
        let (next, end) = local.get();
        if next != end {
            local.set((next + 2, end));
            return next;
        }
        let first = NEXT
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| {
                id.checked_add(BLOCK)
            })
            .expect("scalar domain identity exhausted");
        local.set((first + 2, first + BLOCK));
        first
    })
}

impl ScalarExpr {
    pub(super) fn leaf(node: Node) -> Self {
        let flags = match node {
            Node::Constant(_) | Node::Cbuf { .. } | Node::Builtin(ScalarBuiltin::Group(_)) => 0,
            Node::Builtin(_) => VARYING,
            _ => unreachable!("compound expression in scalar leaf constructor"),
        };
        Self {
            node: Storage::Shared(Arc::new(node)),
            depth: 1,
            nodes: 1,
            flags,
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
