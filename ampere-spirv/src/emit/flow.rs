//! Structured guest regions and single-entry natural loops without a PC switch.
use super::*;
mod loops;
mod planner;
mod reconvergence;
pub(super) use planner::plan;
pub(super) use reconvergence::{Island, prove as reconvergence_islands};

#[derive(Clone, Copy)]
pub(super) struct ExitTails {
    alternate: usize,
    join: usize,
}

pub(super) enum Node {
    Instruction(usize),
    Skip {
        index: usize,
        guard: BranchGuard,
        body: Vec<Node>,
        falls: bool,
    },
    Diamond {
        index: usize,
        guard: BranchGuard,
        jump: usize,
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
        latch: usize,
        body: Vec<Node>,
        falls: bool,
        tails: Option<ExitTails>,
    },
    Break {
        index: usize,
        guard: BranchGuard,
        alternate: bool,
    },
    Call {
        index: usize,
        returned: usize,
        body: std::sync::Arc<Vec<Node>>,
    },
}

impl Gen {
    pub(super) fn forward_flow(
        &mut self,
        guest: &Guest,
        instructions: &[Inst],
        nodes: &[Node],
    ) -> Result<(), Error> {
        let entries = instructions
            .iter()
            .filter_map(|inst| match inst {
                Inst::Branch { target, .. } => Some(*target),
                _ => None,
            })
            .collect();
        self.forward_nodes(guest, instructions, nodes, &entries, None)
    }

    fn forward_nodes(
        &mut self,
        guest: &Guest,
        instructions: &[Inst],
        nodes: &[Node],
        entries: &BTreeSet<usize>,
        mut exits: Option<&mut loops::LoopExits>,
    ) -> Result<(), Error> {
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
            match node {
                Node::Instruction(index) => {
                    let available = instruction_ends[cursor - 1] - index;
                    cursor += self.guest_sequence(guest, instructions, *index, available)? - 1;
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
                    self.forward_nodes(guest, instructions, body, entries, exits.as_deref_mut())?;
                    if *falls {
                        self.module.branch(merge);
                    }
                    self.module.label_id(merge);
                }
                Node::Loop {
                    latch,
                    body,
                    falls,
                    tails,
                } => {
                    let selection = self.natural_loop(
                        guest,
                        instructions,
                        entries,
                        *latch,
                        body,
                        *falls,
                        tails.is_some(),
                    )?;
                    if let Some(tails) = tails {
                        self.loop_exit_tails(guest, instructions, *latch + 1, selection, *tails)?;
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
                    self.forward_nodes(guest, instructions, left, entries, exits.as_deref_mut())?;
                    if *left_falls {
                        if self.shared_branch_barrier.contains(jump) {
                            self.subgroup_shared_barrier();
                        }
                        self.module.branch(merge);
                    }
                    self.module.label_id(right_label);
                    self.forward_nodes(guest, instructions, right, entries, exits.as_deref_mut())?;
                    if *right_falls {
                        self.module.branch(merge);
                    }
                    self.module.label_id(merge);
                    if !left_falls && !right_falls {
                        self.module.code(255, &[]);
                    }
                }
                Node::Break {
                    index,
                    guard,
                    alternate,
                } => {
                    let target = exits.as_deref_mut().ok_or(Error::Code)?;
                    self.natural_loop_break(*index, *guard, *alternate, target);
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
                    self.forward_nodes(guest, instructions, body, entries, None)?;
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
                        let condition = self.module.with_id(167, self.bool_ty, &[outer, inner]);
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
