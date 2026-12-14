//! Structured guest regions and single-entry natural loops without a PC switch.
use super::*;
use rspirv2::{
    core::inst::OpUnreachable,
    operand::{IdRef, LiteralConst},
};
mod acyclic;
mod break_join;
mod closed;
mod loops;
mod planner;
mod procedures;
mod qualified;
mod reconvergence;
mod scopes;
mod tail_merge;
mod tokens;
pub(super) use acyclic::Block as AcyclicBlock;
pub(super) use break_join::prove as break_join_islands;
pub(super) use closed::prove as closed_regions;
pub(super) use planner::{plan, qualified as qualified_plan};
pub(super) use procedures::Procedures;
pub(super) use qualified::scopes as qualified_scopes;
pub(super) use reconvergence::prove as reconvergence_islands;
pub(super) use scopes::prove as forward_scopes;

#[derive(Clone)]
pub(super) struct Island {
    pub end: usize,
    pub body: IslandBody,
}

#[derive(Clone)]
pub(super) enum IslandBody {
    Guarded { split: usize, straight: bool },
    Closed,
    Forward,
    BreakJoin(Vec<AcyclicBlock>),
}

#[derive(Clone, Copy)]
pub(super) struct Epilogue {
    pub(super) start: usize,
    pub(super) end: usize,
}

#[derive(Clone, Copy)]
pub(super) struct ExitTails {
    pub(super) alternate: usize,
    pub(super) alt_end: usize,
}

#[derive(Clone, Copy)]
pub(super) struct OuterBreak {
    pub(super) target: usize,
    pub(super) primary_end: usize,
    pub(super) tail_start: usize,
    pub(super) tail_end: usize,
    pub(super) enclosing_target: usize,
    pub(super) enclosing_alternate: bool,
    pub(super) next_pc: usize,
}

pub(super) struct Case {
    pub entry: usize,
    pub body: Vec<Node>,
    pub falls: bool,
}

pub(super) enum Node {
    Acyclic {
        start: usize,
        end: usize,
        blocks: Vec<AcyclicBlock>,
    },
    Switch {
        index: usize,
        reg: u8,
        uniform: bool,
        cases: Vec<Case>,
        merge_here: bool,
    },
    Router {
        start: usize,
        router_end: usize,
        blocks: Vec<AcyclicBlock>,
        targets: Vec<usize>,
        cases: Vec<Case>,
        local_merge: bool,
        compact: bool,
    },
    Instruction(usize),
    TokenEdge(usize),
    Terminal {
        index: usize,
        guard: BranchGuard,
        start: usize,
        exit: usize,
    },
    Island {
        start: usize,
        island: Island,
    },
    Scope {
        start: usize,
        end: usize,
        body: Vec<Node>,
        falls: bool,
        compact: bool,
    },
    SinglePass {
        start: usize,
        end: usize,
        body: Vec<Node>,
        falls: bool,
    },
    Skip {
        index: usize,
        guard: BranchGuard,
        body: Vec<Node>,
        falls: bool,
    },
    Diamond {
        index: usize,
        guard: BranchGuard,
        jump: Option<usize>,
        copied_tail_end: Option<usize>,
        left: Vec<Node>,
        left_falls: bool,
        right: Vec<Node>,
        right_falls: bool,
    },
    Exit {
        index: usize,
        guard: Guard,
        condition: Guard,
    },
    Kill {
        index: usize,
        guard: Guard,
    },
    Loop {
        header: usize,
        latch: usize,
        continues: bool,
        body: Vec<Node>,
        falls: bool,
        tails: Option<ExitTails>,
        epilogue: Option<Epilogue>,
        outer_break: Option<OuterBreak>,
    },
    Break {
        index: usize,
        guard: BranchGuard,
        alternate: bool,
        tail: Option<(usize, usize)>,
    },
    Continue {
        index: usize,
        guard: BranchGuard,
    },
    Call {
        index: usize,
        returned: usize,
        body: std::sync::Arc<Vec<Node>>,
    },
}

struct Flow<'a> {
    guest: &'a Guest,
    instructions: &'a [Inst],
    dispatch: &'a crate::blocks::Plan,
    entries: BTreeSet<usize>,
}

impl Gen {
    pub(super) fn forward_flow(
        &mut self,
        guest: &Guest,
        instructions: &[Inst],
        dispatch: &crate::blocks::Plan,
        nodes: &[Node],
    ) -> Result<(), Error> {
        let entries = instructions
            .iter()
            .filter_map(|inst| match inst {
                Inst::Branch { target, .. } => Some(*target),
                _ => None,
            })
            .collect();
        let flow = Flow {
            guest,
            instructions,
            dispatch,
            entries,
        };
        self.fragment_uniform_entry = guest.stage == Stage::Fragment;
        let result = self.forward_nodes(&flow, nodes, None);
        self.fragment_uniform_entry = false;
        result
    }

    fn forward_nodes(
        &mut self,
        flow: &Flow<'_>,
        nodes: &[Node],
        mut exits: Option<&mut loops::LoopExits>,
    ) -> Result<(), Error> {
        let Flow {
            guest,
            instructions,
            entries,
            ..
        } = flow;
        let mut instruction_ends = vec![0; nodes.len()];
        for ordinal in (0..nodes.len()).rev() {
            if let Node::Instruction(index) = nodes[ordinal] {
                instruction_ends[ordinal] = match nodes.get(ordinal + 1) {
                    Some(Node::Instruction(next))
                        if *next == index + 1 && !entries.contains(next) =>
                    {
                        instruction_ends[ordinal + 1]
                    }
                    _ => index + 1,
                };
            }
        }
        let mut cursor = 0;
        while cursor < nodes.len() {
            let node = &nodes[cursor];
            cursor += 1;
            if !matches!(node, Node::Instruction(_)) {
                // No admission through a token, guest branch, return, call
                // or dispatcher. A later node needs its own cohort proof.
                self.fragment_uniform_entry = false;
            }
            match node {
                Node::Acyclic { end, blocks, .. } => {
                    self.acyclic_scope(flow, blocks, *end)?;
                }
                Node::Switch {
                    index,
                    reg,
                    uniform,
                    cases,
                    merge_here,
                } => {
                    self.source_table_switch(
                        flow,
                        *index,
                        *reg,
                        *uniform,
                        cases,
                        if *merge_here {
                            None
                        } else {
                            Some(exits.as_deref_mut().ok_or(Error::Code)?)
                        },
                    )?;
                }
                Node::Router {
                    router_end,
                    blocks,
                    targets,
                    cases,
                    local_merge,
                    compact,
                    ..
                } => {
                    self.emit_router(
                        flow,
                        *router_end,
                        blocks,
                        targets,
                        cases,
                        *local_merge,
                        *compact,
                        exits.as_deref_mut(),
                    )?;
                }
                Node::TokenEdge(index) => {
                    if self.shared_branch_barrier.contains(index) {
                        self.subgroup_shared_barrier();
                    }
                }
                Node::Instruction(index) => {
                    let available = instruction_ends[cursor - 1] - index;
                    cursor += self.guest_sequence(guest, instructions, *index, available)? - 1;
                }
                Node::Terminal {
                    index,
                    guard,
                    start,
                    exit,
                } => {
                    self.terminal_tail(flow, *index, *guard, *start, *exit)?;
                }
                Node::Island { start, island } => {
                    self.dispatch_island(guest, instructions, flow.dispatch, *start, island)?;
                }
                Node::Scope {
                    start,
                    end,
                    body,
                    falls,
                    compact,
                } => {
                    self.guest_span(guest, instructions, *start, *start + 1)?;
                    if *compact {
                        self.forward_nodes(flow, body, None)?;
                    } else {
                        self.single_pass_scope(flow, body, *falls)?;
                    }
                    self.guest_span(guest, instructions, *end - 1, *end)?;
                }
                Node::SinglePass { body, falls, .. } => {
                    self.single_pass_scope(flow, body, *falls)?;
                }
                Node::Skip {
                    index,
                    guard,
                    body,
                    falls,
                } => {
                    if self.shared_branch_barrier.contains(index) {
                        self.subgroup_shared_barrier();
                    }
                    let condition = self.branch_guard(*guard);
                    let merge = self.module.id();
                    let run = self.module.id();
                    self.module.selection_merge(merge);
                    self.module.branch_cond(condition, merge, run);
                    self.module.label_id(run);
                    self.forward_nodes(flow, body, exits.as_deref_mut())?;
                    if *falls {
                        self.module.branch(merge);
                    }
                    self.module.label_id(merge);
                }
                Node::Loop {
                    latch,
                    continues,
                    body,
                    falls,
                    tails,
                    epilogue,
                    outer_break,
                    ..
                } => {
                    let select = tails.is_some() || outer_break.is_some();
                    let selection = if *continues {
                        self.continue_loop(flow, body, *falls, select)?
                    } else {
                        self.natural_loop(flow, *latch, body, *falls, select, *epilogue)?
                    };
                    if let Some(tails) = *tails {
                        self.loop_exit_tails(guest, instructions, *latch + 1, selection, tails)?;
                    } else if let Some(outer) = *outer_break {
                        self.loop_outer_break(
                            flow,
                            *latch + 1,
                            selection,
                            outer,
                            exits.as_deref_mut().ok_or(Error::Code)?,
                        )?;
                    }
                }
                Node::Diamond {
                    index,
                    guard,
                    jump,
                    left,
                    left_falls,
                    right,
                    right_falls,
                    ..
                } => {
                    if self.shared_branch_barrier.contains(index) {
                        self.subgroup_shared_barrier();
                    }
                    let condition = self.branch_guard(*guard);
                    let left_label = self.module.id();
                    let right_label = self.module.id();
                    let merge = self.module.id();
                    self.module.selection_merge(merge);
                    self.module.branch_cond(condition, right_label, left_label);
                    self.module.label_id(left_label);
                    self.forward_nodes(flow, left, exits.as_deref_mut())?;
                    if *left_falls {
                        if jump.is_some_and(|at| self.shared_branch_barrier.contains(&at)) {
                            self.subgroup_shared_barrier();
                        }
                        self.module.branch(merge);
                    }
                    self.module.label_id(right_label);
                    self.forward_nodes(flow, right, exits.as_deref_mut())?;
                    if *right_falls {
                        self.module.branch(merge);
                    }
                    self.module.label_id(merge);
                    if !left_falls && !right_falls {
                        self.module.emit(OpUnreachable);
                    }
                }
                Node::Break {
                    index,
                    guard,
                    alternate,
                    tail,
                } => {
                    let target = exits.as_deref_mut().ok_or(Error::Code)?;
                    self.natural_loop_break(flow, *index, *guard, *alternate, *tail, target)?;
                }
                Node::Continue { index, guard } => {
                    let target = exits.as_deref_mut().ok_or(Error::Code)?;
                    self.natural_loop_continue(*index, *guard, target)?;
                }
                Node::Call {
                    index,
                    returned,
                    body,
                } => {
                    if self.shared_branch_barrier.contains(index) {
                        self.subgroup_shared_barrier();
                    }
                    let Inst::Branch { guard, .. } = instructions[*index] else {
                        return Err(Error::Code);
                    };
                    let merge = if guard.is_always() {
                        None
                    } else {
                        let condition = self.branch_guard(guard);
                        let run = self.module.id();
                        let merge = self.module.id();
                        self.module.selection_merge(merge);
                        self.module.branch_cond(condition, run, merge);
                        self.module.label_id(run);
                        Some(merge)
                    };
                    self.forward_nodes(flow, body, None)?;
                    if self.shared_branch_barrier.contains(returned) {
                        self.subgroup_shared_barrier();
                    }
                    if let Some(merge) = merge {
                        self.module.branch(merge);
                        self.module.label_id(merge);
                    }
                }
                Node::Exit { index, guard, .. } | Node::Kill { index, guard } => {
                    if self.shared_branch_barrier.contains(index) {
                        self.subgroup_shared_barrier();
                    }
                    let secondary = match node {
                        Node::Exit { condition, .. } => *condition,
                        _ => Guard::always(),
                    };
                    let merge = if !guard.is_always() || !secondary.is_always() {
                        let outer = self.guard(*guard);
                        let inner = self.guard(secondary);
                        let condition =
                            spv_binary!(self.module, OpLogicalAnd, self.bool_ty, outer, inner);
                        let run = self.module.id();
                        let merge = self.module.id();
                        self.module.selection_merge(merge);
                        self.module.branch_cond(condition, run, merge);
                        self.module.label_id(run);
                        Some(merge)
                    } else {
                        None
                    };
                    if matches!(node, Node::Exit { .. }) {
                        self.native_return();
                    } else {
                        self.native_fault_flush();
                        self.module.kill();
                    }
                    if let Some(merge) = merge {
                        self.module.label_id(merge);
                    }
                }
            }
        }
        Ok(())
    }
}

// A bounded indirect branch keeps its executed register and one case body.
impl Gen {
    fn source_table_switch(
        &mut self,
        flow: &Flow<'_>,
        index: usize,
        reg: u8,
        uniform: bool,
        cases: &[Case],
        enclosing: Option<&mut loops::LoopExits>,
    ) -> Result<(), Error> {
        if self.shared_branch_barrier.contains(&index) {
            self.subgroup_shared_barrier();
        }
        let raw = if uniform {
            self.operand(
                Operand {
                    val: Val::Ur(reg),
                    abs: false,
                    neg: false,
                },
                false,
            )?
        } else {
            self.reg(reg)
        };
        let shift = self.uconst(4);
        let pc = spv_shift!(self.module, OpShiftRightLogical, self.uint_ty, raw, shift);
        let labels: Vec<_> = cases.iter().map(|_| self.module.id()).collect();
        let missing = self.module.id();
        let merge = self.module.id();
        self.module.selection_merge(merge);
        self.module.switch_u32(
            pc,
            missing,
            cases
                .iter()
                .zip(&labels)
                .map(|(case, &label)| (LiteralConst::from(case.entry as u32), IdRef::from(label)))
                .collect(),
        )?;
        self.module.label_id(missing);
        // The qualified immutable source certificate excludes this value. Do
        // not turn it into one of the real arms if the ABI contract is broken.
        if self.native_fault_reporting() {
            let shift = self.uconst(4);
            let byte = spv_shift!(self.module, OpShiftLeftLogical, self.uint_ty, pc, shift);
            let address = self.native_widen(byte);
            self.native_fault(address, 16, crate::interface::ACCESS_EXECUTE, u32::MAX);
        }
        self.module.ret();
        let local_merge = enclosing.is_none();
        let mut local = loops::LoopExits::scope(merge);
        let exits = match enclosing {
            Some(exits) => exits,
            None => &mut local,
        };
        for (case, label) in cases.iter().zip(labels) {
            self.module.label_id(label);
            self.forward_nodes(flow, &case.body, Some(&mut *exits))?;
            if case.falls {
                self.module.branch(exits.merge());
            }
        }
        self.module.label_id(merge);
        if !local_merge {
            // Non-tail exits still belong to the enclosing synthetic loop.
            self.module.emit(OpUnreachable);
        }
        Ok(())
    }

    fn emit_router(
        &mut self,
        flow: &Flow<'_>,
        router_end: usize,
        blocks: &[AcyclicBlock],
        targets: &[usize],
        cases: &[Case],
        local_merge: bool,
        compact: bool,
        enclosing: Option<&mut loops::LoopExits>,
    ) -> Result<(), Error> {
        let chosen = self.acyclic_router(flow, blocks, router_end, targets)?;
        if local_merge && !compact {
            let header = self.module.id();
            let run = self.module.id();
            let continued = self.module.id();
            let loop_merge = self.module.id();
            self.module.branch(header);
            self.module.label_id(header);
            self.module.loop_merge(loop_merge, continued);
            self.module.branch(run);
            self.module.label_id(run);
            let mut local = loops::LoopExits::scope(loop_merge);
            self.loop_depth += 1;
            let res =
                self.emit_router_switch(flow, chosen, cases, Some(&mut local), Some(loop_merge));
            self.loop_depth -= 1;
            res?;
            self.module.label_id(continued);
            self.module.branch(header);
            self.module.label_id(loop_merge);
            return Ok(());
        }
        self.emit_router_switch(
            flow,
            chosen,
            cases,
            if local_merge { None } else { enclosing },
            None,
        )
    }

    fn emit_router_switch(
        &mut self,
        flow: &Flow<'_>,
        chosen: u32,
        cases: &[Case],
        mut exits: Option<&mut loops::LoopExits>,
        loop_merge: Option<u32>,
    ) -> Result<(), Error> {
        let labels: Vec<_> = cases.iter().map(|_| self.module.id()).collect();
        let sw_merge = self.module.id();
        if cases.len() == 2 {
            let expected = self.uconst(cases[0].entry as u32);
            let take_first = spv_binary!(self.module, OpIEqual, self.bool_ty, chosen, expected);
            self.module.selection_merge(sw_merge);
            self.module.branch_cond(take_first, labels[0], labels[1]);
        } else {
            let default = *labels.last().ok_or(Error::Code)?;
            self.module.selection_merge(sw_merge);
            self.module.switch_u32(
                chosen,
                default,
                cases[..cases.len() - 1]
                    .iter()
                    .zip(&labels[..labels.len() - 1])
                    .map(|(case, &label)| {
                        (LiteralConst::from(case.entry as u32), IdRef::from(label))
                    })
                    .collect(),
            )?;
        }
        let mut any_falls = false;
        for (case, label) in cases.iter().zip(labels) {
            self.module.label_id(label);
            self.forward_nodes(flow, &case.body, exits.as_deref_mut())?;
            if case.falls {
                any_falls = true;
                self.module.branch(sw_merge);
            }
        }
        self.module.label_id(sw_merge);
        if let Some(loop_merge) = loop_merge {
            if any_falls {
                self.module.branch(loop_merge);
            } else {
                self.module.emit(OpUnreachable);
            }
        }
        Ok(())
    }
}
