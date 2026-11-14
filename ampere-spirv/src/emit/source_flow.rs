//! Task- and specialization-independent structured emission plan.
use super::flow::{self, Node};
use crate::{blocks::Call, decode::Inst};
use std::{
    collections::{BTreeMap, HashSet},
    mem::size_of,
    sync::Arc,
};

pub(crate) struct SourceFlow(pub(super) Option<(Vec<Node>, bool)>);

impl SourceFlow {
    pub(crate) fn new(instructions: &[Inst], calls: Option<&BTreeMap<usize, Call>>) -> Self {
        Self(flow::plan(instructions, calls))
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        self.0
            .as_ref()
            .map_or(0, |(nodes, _)| node_bytes(nodes, &mut HashSet::new()))
    }
}

fn node_bytes(nodes: &Vec<Node>, seen: &mut HashSet<usize>) -> usize {
    let mut bytes = nodes.capacity().saturating_mul(size_of::<Node>());
    for node in nodes {
        let children = match node {
            Node::Skip { body, .. } | Node::Loop { body, .. } => node_bytes(body, seen),
            Node::Call { body, .. } => {
                if seen.insert(Arc::as_ptr(body) as usize) {
                    (size_of::<Vec<Node>>() + 2 * size_of::<usize>())
                        .saturating_add(node_bytes(body, seen))
                } else {
                    0
                }
            }
            Node::Diamond { left, right, .. } => {
                node_bytes(left, seen).saturating_add(node_bytes(right, seen))
            }
            _ => 0,
        };
        bytes = bytes.saturating_add(children);
    }
    bytes
}
