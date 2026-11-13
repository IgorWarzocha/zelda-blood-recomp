//! Structured guest regions and single-entry natural loops without a PC switch.
use super::*;
mod loops;
mod planner;
pub(super) use planner::plan;

pub(super) enum Node {
    Instruction(usize),
    Skip {
        index: usize,
        guard: Guard,
        body: Vec<Node>,
        falls: bool,
    },
    Exit {
        index: usize,
        guard: Guard,
    },
    Kill {
        index: usize,
        guard: Guard,
    },
    Loop {
        latch: usize,
        body: Vec<Node>,
        falls: bool,
    },
    Break {
        index: usize,
        guard: Guard,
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
        loop_merge: Option<u32>,
    ) -> Result<(), Error> {
        let mut cursor = 0;
        while cursor < nodes.len() {
            let node = &nodes[cursor];
            cursor += 1;
            match node {
                Node::Instruction(index) => {
                    let mut available = 1;
                    for offset in 0..3 {
                        match nodes.get(cursor + offset) {
                            Some(Node::Instruction(next))
                                if *next == index + offset + 1 && !entries.contains(next) =>
                            {
                                available += 1;
                            }
                            _ => break,
                        }
                    }
                    cursor += self.guest_instruction(guest, instructions, *index, available)? - 1;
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
                    let condition = self.guard(*guard);
                    let merge = self.module.id();
                    let run = self.module.id();
                    self.module.selection_merge(merge);
                    self.module.branch_cond(condition, merge, run);
                    self.module.label_id(run);
                    self.forward_nodes(guest, instructions, body, entries, loop_merge)?;
                    if *falls {
                        self.module.branch(merge);
                    }
                    self.module.label_id(merge);
                }
                Node::Loop { latch, body, falls } => {
                    self.natural_loop(guest, instructions, entries, *latch, body, *falls)?;
                }
                Node::Break { index, guard } => {
                    let target = loop_merge.ok_or(Error::Code)?;
                    self.natural_loop_break(*index, *guard, target);
                }
                Node::Exit { index, guard } | Node::Kill { index, guard } => {
                    if self.shared_branch_barrier.contains(index) {
                        self.subgroup_shared_barrier();
                    }
                    let merge = if !guard.is_always() {
                        let condition = self.guard(*guard);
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
