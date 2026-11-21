//! Task- and specialization-independent structured emission plan.
use super::flow::{self, Island, IslandBody, Node};
use crate::{
    blocks::{BarrierSites, Call, ConstantTargets},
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
        let mut structured = flow::plan(&guest.words, instructions, calls, &BTreeMap::new(), false);
        let mut islands = if structured.is_none() && (calls.is_some() || targets.is_some()) {
            flow::reconvergence_islands(
                &guest.words,
                instructions,
                targets,
                guest.stage == Stage::Compute,
            )
        } else {
            BTreeMap::new()
        };
        if guest.stage == Stage::Compute && structured.is_none() {
            structured = flow::plan(&guest.words, instructions, calls, &islands, true);
        }
        if structured.is_none()
            && guest.stage == Stage::Compute
            && calls.is_some_and(BTreeMap::is_empty)
        {
            let mut recovered = flow::closed_regions(&guest.words, instructions);
            recovered.extend(flow::forward_scopes(&guest.words, instructions, &islands));
            if !recovered.is_empty() {
                let mut local = islands.clone();
                local.extend(recovered);
                // Retain local recovery only when the complete source proof
                // eliminates the enclosing whole-function dispatcher.
                if let Some(plan) = flow::plan(&guest.words, instructions, calls, &local, true) {
                    structured = Some(plan);
                    islands = local;
                }
            }
        }
        Self(structured, islands)
    }

    pub(crate) fn block_boundaries(&self) -> impl Iterator<Item = usize> + '_ {
        self.1.iter().flat_map(|(&at, island)| [at, island.end])
    }

    pub(crate) fn constrain_shared_barriers(&mut self, barriers: &(BarrierSites, BarrierSites)) {
        // A store outside a loop can make a later load inject a subgroup
        // barrier inside it. Source-only independence does not cover that
        // convergent operation, so retain dispatch for this recovered class.
        let local_barrier = self.1.iter().any(|(&start, island)| {
            matches!(island.body, IslandBody::Closed | IslandBody::Forward)
                && (barriers.0.intersects(start, island.end - 1)
                    || barriers.1.intersects(start, island.end - 1))
        });
        if local_barrier
            || self
                .0
                .as_ref()
                .is_some_and(|(nodes, _)| shared_continuation(nodes, barriers, &mut HashSet::new()))
        {
            self.0 = None;
            self.1.retain(|_, island| {
                !matches!(island.body, IslandBody::Closed | IslandBody::Forward)
            });
        }
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        let structured = self
            .0
            .as_ref()
            .map_or(0, |(nodes, _)| node_bytes(nodes, &mut HashSet::new()));
        structured.saturating_add(self.1.len().saturating_mul(size_of::<(usize, Island)>()))
    }
}

fn shared_continuation(
    nodes: &[Node],
    barriers: &(BarrierSites, BarrierSites),
    seen: &mut HashSet<usize>,
) -> bool {
    nodes.iter().any(|node| match node {
        Node::Loop {
            header,
            latch,
            continues,
            body,
            ..
        } => {
            (*continues
                && (barriers.0.intersects(*header, *latch)
                    || barriers.1.intersects(*header, *latch)))
                || shared_continuation(body, barriers, seen)
        }
        Node::Skip { body, .. } | Node::Scope { body, .. } => {
            shared_continuation(body, barriers, seen)
        }
        Node::Diamond {
            index,
            copied_tail_end,
            left,
            right,
            ..
        } => {
            // Early scalar-tail paths bypass the original trailing jump. A
            // source-only effect proof cannot cover an injected shared barrier.
            copied_tail_end.is_some_and(|end| {
                barriers.0.intersects(*index, end - 1) || barriers.1.intersects(*index, end - 1)
            }) || shared_continuation(left, barriers, seen)
                || shared_continuation(right, barriers, seen)
        }
        Node::Call { body, .. } => {
            seen.insert(Arc::as_ptr(body) as usize) && shared_continuation(body, barriers, seen)
        }
        _ => false,
    })
}

fn node_bytes(nodes: &Vec<Node>, seen: &mut HashSet<usize>) -> usize {
    let mut bytes = nodes.capacity().saturating_mul(size_of::<Node>());
    for node in nodes {
        let children = match node {
            Node::Skip { body, .. } | Node::Loop { body, .. } | Node::Scope { body, .. } => {
                node_bytes(body, seen)
            }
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
