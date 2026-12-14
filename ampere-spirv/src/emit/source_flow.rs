//! Task- and specialization-independent structured emission plan.
use super::flow::{self, Island, IslandBody, Node};
use crate::{
    blocks::{BarrierSites, Call, ConstantTargets},
    decode::Inst,
    program::{Guest, Stage},
};
use rspirv2::core::inst::OpUnreachable;
use std::{
    collections::{BTreeMap, HashSet},
    mem::size_of,
    sync::Arc,
};

pub(crate) struct SourceFlow(
    pub(super) Option<(Vec<Node>, bool)>,
    pub(super) BTreeMap<usize, Island>,
    pub(super) Option<QualifiedFlow>,
);

pub(super) struct QualifiedFlow {
    bytes: u32,
    nodes: Vec<Node>,
    falls: bool,
    scopes: Vec<(usize, usize)>,
}

impl SourceFlow {
    pub(crate) fn new(
        guest: &Guest,
        instructions: &[Inst],
        calls: Option<&BTreeMap<usize, Call>>,
        targets: Option<&ConstantTargets>,
    ) -> Self {
        let mut structured = flow::plan(&guest.words, instructions, calls, &BTreeMap::new(), false);
        let mut islands = if structured.is_none() && (calls.is_some() || targets.is_some()) {
            flow::reconvergence_islands(&guest.words, instructions, targets, true, false)
        } else {
            BTreeMap::new()
        };
        if structured.is_none() {
            structured = flow::plan(&guest.words, instructions, calls, &islands, true);
        }
        if structured.is_none()
            && let Some(calls) = calls
        {
            let procedures = flow::Procedures::new(calls);
            let mut recovered = flow::closed_regions(&guest.words, instructions, &procedures);
            recovered.extend(flow::forward_scopes(
                &guest.words,
                instructions,
                &islands,
                &procedures,
            ));
            if !recovered.is_empty() {
                let mut local = islands.clone();
                local.extend(recovered);
                structured = flow::plan(&guest.words, instructions, Some(calls), &local, true);
                islands = local;
            }
        }
        if structured.is_none() && (calls.is_some() || targets.is_some()) {
            // Keep a proved native region plan ahead of local PC loops. A
            // private token interval must not replace already structured work.
            islands.extend(flow::reconvergence_islands(
                &guest.words,
                instructions,
                targets,
                true,
                true,
            ));
            structured = flow::plan(&guest.words, instructions, calls, &islands, true);
        }
        if structured.is_none() {
            // Closed intervals retain their exact original PC cases even when
            // another region still needs dispatch. Forward scopes require the
            // complete native plan and have no fallback-dispatch emitter.
            islands.retain(|_, island| !matches!(island.body, IslandBody::Forward));
            if let Some(calls) = calls {
                islands.extend(flow::break_join_islands(
                    &guest.words,
                    instructions,
                    &flow::Procedures::new(calls),
                    &islands,
                ));
            }
        }
        let qualified = if structured.is_none()
            && matches!(
                guest.stage,
                Stage::Vertex
                    | Stage::TessControl
                    | Stage::TessEval
                    | Stage::Geometry
                    | Stage::Fragment
                    | Stage::Compute
            ) {
            targets
                .and_then(ConstantTargets::qualified)
                .and_then(|qtargets| {
                    let qscopes = flow::qualified_scopes(&guest.words, instructions, qtargets)?;
                    let try_plan = |scopes: &BTreeMap<usize, Island>, shared_tails: bool| {
                        flow::qualified_plan(
                            &guest.words,
                            instructions,
                            calls,
                            scopes,
                            qtargets,
                            shared_tails,
                        )
                        .map(|(nodes, falls)| {
                            let checked_scopes = scopes
                                .iter()
                                .filter(|(_, island)| {
                                    matches!(
                                        island.body,
                                        IslandBody::Closed
                                            | IslandBody::Forward
                                            | IslandBody::BreakJoin(_)
                                    )
                                })
                                .map(|(&start, island)| (start, island.end))
                                .collect();
                            QualifiedFlow {
                                bytes: qtargets.bytes(),
                                nodes,
                                falls,
                                scopes: checked_scopes,
                            }
                        })
                    };
                    try_plan(&qscopes, false).or_else(|| {
                        // Compose qualified forward scopes with non-overlapping
                        // reconvergence / closed / forward scopes when the rest
                        // of the shader also relies on proved local scopes.
                        let mut combined = qscopes.clone();
                        for (&start, island) in &islands {
                            let overlaps = combined
                                .iter()
                                .any(|(&s, i)| start < i.end && s < island.end);
                            if !overlaps {
                                combined.insert(start, island.clone());
                            }
                        }
                        let empty_calls = BTreeMap::new();
                        let procedures = flow::Procedures::new(calls.unwrap_or(&empty_calls));
                        for (start, island) in
                            flow::forward_scopes(&guest.words, instructions, &combined, &procedures)
                        {
                            let overlaps = combined
                                .iter()
                                .any(|(&s, i)| start < i.end && s < island.end);
                            if !overlaps {
                                combined.insert(start, island);
                            }
                        }
                        try_plan(&combined, true)
                    })
                })
        } else {
            None
        };
        Self(structured, islands, qualified)
    }

    pub(crate) fn qualified_constant_bytes(&self) -> Option<u32> {
        self.2.as_ref().map(|qualified| qualified.bytes)
    }

    pub(crate) fn block_boundaries(&self) -> impl Iterator<Item = usize> + '_ {
        self.1.iter().flat_map(|(&at, island)| [at, island.end])
    }

    pub(crate) fn constrain_shared_barriers(&mut self, barriers: &(BarrierSites, BarrierSites)) {
        if self.2.as_ref().is_some_and(|qualified| {
            qualified.scopes.iter().any(|&(start, end)| {
                barriers.0.intersects(start, end - 1) || barriers.1.intersects(start, end - 1)
            }) || shared_continuation(&qualified.nodes, barriers, &mut HashSet::new())
        }) {
            self.2 = None;
        }
        // A store outside a loop can make a later load inject a subgroup
        // barrier inside it. Source-only independence does not cover that
        // convergent operation, so retain dispatch for this recovered class.
        let before = self.1.len();
        self.1.retain(|&start, island| {
            !matches!(
                island.body,
                IslandBody::Closed | IslandBody::Forward | IslandBody::BreakJoin(_)
            ) || !(barriers.0.intersects(start, island.end - 1)
                || barriers.1.intersects(start, island.end - 1))
        });
        if self.1.len() != before
            || self
                .0
                .as_ref()
                .is_some_and(|(nodes, _)| shared_continuation(nodes, barriers, &mut HashSet::new()))
        {
            self.0 = None;
            // Forward scopes have no fallback-dispatch emitter. Independent
            // closed intervals retain their exact original PCs without the
            // invalidated enclosing native plan.
            self.1
                .retain(|_, island| !matches!(island.body, IslandBody::Forward));
        }
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        let structured = self
            .0
            .as_ref()
            .map_or(0, |(nodes, _)| node_bytes(nodes, &mut HashSet::new()));
        structured
            .saturating_add(self.1.len().saturating_mul(size_of::<(usize, Island)>()))
            .saturating_add(
                self.1
                    .values()
                    .map(|island| match &island.body {
                        IslandBody::BreakJoin(blocks) => {
                            blocks.capacity() * size_of::<flow::AcyclicBlock>()
                        }
                        _ => 0,
                    })
                    .sum::<usize>(),
            )
            .saturating_add(self.2.as_ref().map_or(0, |qualified| {
                qualified.scopes.capacity() * size_of::<(usize, usize)>()
                    + node_bytes(&qualified.nodes, &mut HashSet::new())
            }))
    }
}

fn shared_continuation(
    nodes: &[Node],
    barriers: &(BarrierSites, BarrierSites),
    seen: &mut HashSet<usize>,
) -> bool {
    nodes.iter().any(|node| match node {
        Node::Acyclic { start, end, .. } => {
            barriers.0.intersects(*start, *end - 1) || barriers.1.intersects(*start, *end - 1)
        }
        Node::Switch { cases, .. } => cases
            .iter()
            .any(|case| shared_continuation(&case.body, barriers, seen)),
        Node::Router {
            start,
            router_end,
            cases,
            ..
        } => {
            barriers.0.intersects(*start, *router_end - 1)
                || barriers.1.intersects(*start, *router_end - 1)
                || cases
                    .iter()
                    .any(|case| shared_continuation(&case.body, barriers, seen))
        }
        Node::Loop {
            header,
            latch,
            continues,
            body,
            tails,
            epilogue,
            outer_break,
            ..
        } => {
            epilogue.is_some_and(|tail| {
                barriers.0.intersects(tail.start, tail.end - 1)
                    || barriers.1.intersects(tail.start, tail.end - 1)
            }) || tails.is_some_and(|t| {
                let end = t.alt_end.max(*latch + 1);
                barriers.0.intersects(*header, end - 1) || barriers.1.intersects(*header, end - 1)
            }) || outer_break.is_some_and(|o| {
                let end = o.next_pc.max(o.tail_end).max(*latch + 1);
                barriers.0.intersects(*header, end - 1) || barriers.1.intersects(*header, end - 1)
            }) || (*continues
                && (barriers.0.intersects(*header, *latch)
                    || barriers.1.intersects(*header, *latch)))
                || shared_continuation(body, barriers, seen)
        }
        Node::Skip { body, .. } | Node::Scope { body, .. } => {
            shared_continuation(body, barriers, seen)
        }
        Node::SinglePass {
            start, end, body, ..
        } => {
            barriers.0.intersects(*start, *end - 1)
                || barriers.1.intersects(*start, *end - 1)
                || shared_continuation(body, barriers, seen)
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
        Node::Break {
            tail: Some((start, end)),
            ..
        } => {
            *start < *end
                && (barriers.0.intersects(*start, *end - 1)
                    || barriers.1.intersects(*start, *end - 1))
        }
        Node::Terminal { start, exit, .. } => {
            barriers.0.intersects(*start, *exit) || barriers.1.intersects(*start, *exit)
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
            Node::Acyclic { blocks, .. } => blocks.capacity() * size_of::<flow::AcyclicBlock>(),
            Node::Switch { cases, .. } => {
                cases.capacity() * size_of::<flow::Case>()
                    + cases
                        .iter()
                        .map(|case| node_bytes(&case.body, seen))
                        .sum::<usize>()
            }
            Node::Router {
                blocks,
                targets,
                cases,
                ..
            } => {
                blocks.capacity() * size_of::<flow::AcyclicBlock>()
                    + targets.capacity() * size_of::<usize>()
                    + cases.capacity() * size_of::<flow::Case>()
                    + cases
                        .iter()
                        .map(|case| node_bytes(&case.body, seen))
                        .sum::<usize>()
            }
            Node::Skip { body, .. }
            | Node::Loop { body, .. }
            | Node::Scope { body, .. }
            | Node::SinglePass { body, .. } => node_bytes(body, seen),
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

impl super::Gen {
    pub(super) fn qualified_source_flow(
        &mut self,
        guest: &Guest,
        instructions: &[Inst],
        dispatch: &crate::blocks::Plan,
        qualified: &QualifiedFlow,
        fallback: &BTreeMap<usize, Island>,
        constants: &[crate::interface::ConstantUse],
    ) -> Result<(), crate::error::Error> {
        if self.native.is_none() {
            return self.dispatch_flow(guest, instructions, dispatch, fallback);
        }
        // The push-constant root and its immutable bank descriptors are shared by
        // all invocations of this draw. This guard is dynamically uniform in
        // every fragment derivative group, including helper invocations.
        // It qualifies a domain; it performs no guest load or early fault.
        let targets = dispatch
            .constant_targets
            .as_ref()
            .and_then(ConstantTargets::qualified)
            .ok_or(crate::error::Error::Code)?;
        let proof = self.native_constant_domain(qualified.bytes, constants, targets.loads());
        if proof.all_static {
            self.native_constant_domain_enter(proof);
            self.qualified_forward_flow(guest, instructions, dispatch, qualified)?;
            self.native_constant_domain_leave();
            return Ok(());
        }
        let fast = self.module.id();
        let slow = self.module.id();
        let merge = self.module.id();
        self.module.selection_merge(merge);
        self.module.branch_cond(proof.valid, fast, slow);
        self.module.label_id(fast);
        self.native_constant_domain_enter(proof);
        self.qualified_forward_flow(guest, instructions, dispatch, qualified)?;
        self.native_constant_domain_leave();
        self.module.label_id(slow);
        // Any missing/short bank retains all original reached loads and faults.
        // In particular, C1 keeps its zero-result indirect edge to PC zero.
        self.dispatch_flow(guest, instructions, dispatch, fallback)?;
        self.module.label_id(merge);
        self.module.emit(OpUnreachable);
        Ok(())
    }

    fn qualified_forward_flow(
        &mut self,
        guest: &Guest,
        instructions: &[Inst],
        dispatch: &crate::blocks::Plan,
        qualified: &QualifiedFlow,
    ) -> Result<(), crate::error::Error> {
        self.forward_flow(guest, instructions, dispatch, &qualified.nodes)?;
        if qualified.falls {
            if self.native_fault_reporting() {
                let address = self.native_u64(instructions.len() as u64 * 16);
                self.native_fault(address, 16, crate::interface::ACCESS_EXECUTE, u32::MAX);
            }
            self.module.ret();
        }
        Ok(())
    }
}
