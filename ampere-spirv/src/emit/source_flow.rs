//! Task- and specialization-independent structured emission plan.
use super::flow::{self, Island, Node};
use crate::{
    blocks::{Call, ConstantTargets},
    decode::Inst,
    program::{Guest, Stage},
};
use std::{
    collections::{BTreeMap, HashSet},
    mem::size_of,
    sync::Arc,
};

pub(crate) struct SourceFlow(
    pub(super) Option<(Vec<Node>, bool)>,
    pub(super) BTreeMap<usize, Island>,
);

impl SourceFlow {
    pub(crate) fn new(
        guest: &Guest,
        instructions: &[Inst],
        calls: Option<&BTreeMap<usize, Call>>,
        targets: Option<&ConstantTargets>,
    ) -> Self {
        let mut structured = flow::plan(&guest.words, instructions, calls, &BTreeMap::new());
        let islands = if structured.is_none() && (calls.is_some() || targets.is_some()) {
            flow::reconvergence_islands(
                &guest.words,
                instructions,
                targets,
                guest.stage == Stage::Compute,
            )
        } else {
            BTreeMap::new()
        };
        if guest.stage == Stage::Compute && !islands.is_empty() {
            // A closed scope exposes only one successor. Keep its dispatcher
            // local so an enclosing guest loop retains its real join and backedge.
            structured = flow::plan(&guest.words, instructions, calls, &islands);
        }
        Self(structured, islands)
    }

    pub(crate) fn block_boundaries(&self) -> impl Iterator<Item = usize> + '_ {
        self.1.iter().flat_map(|(&at, island)| [at, island.end])
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        let structured = self
            .0
            .as_ref()
            .map_or(0, |(nodes, _)| node_bytes(nodes, &mut HashSet::new()));
        structured.saturating_add(self.1.len().saturating_mul(size_of::<(usize, Island)>()))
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
