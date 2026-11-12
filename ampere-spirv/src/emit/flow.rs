//! Structured forward guest control flow, without an artificial PC loop.
//! Crossing regions and reachable backedges retain the explicit dispatcher.
use super::*;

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
}

pub(super) fn plan(instructions: &[Inst]) -> Option<(Vec<Node>, bool)> {
    region(instructions, 0, instructions.len())
}

fn region(instructions: &[Inst], mut at: usize, end: usize) -> Option<(Vec<Node>, bool)> {
    let mut nodes = Vec::new();
    while at < end {
        match instructions[at] {
            Inst::Branch { target, guard } => {
                if target <= at || target > end {
                    return None;
                }
                if guard.is_always() {
                    at = target;
                    continue;
                }
                let (body, falls) = region(instructions, at + 1, target)?;
                nodes.push(Node::Skip {
                    index: at,
                    guard,
                    body,
                    falls,
                });
                at = target;
            }
            Inst::Indirect { .. } => return None,
            Inst::Exit { guard } => {
                nodes.push(Node::Exit { index: at, guard });
                if guard.is_always() {
                    return Some((nodes, false));
                }
                at += 1;
            }
            Inst::Kill { guard } => {
                nodes.push(Node::Kill { index: at, guard });
                if guard.is_always() {
                    return Some((nodes, false));
                }
                at += 1;
            }
            _ => {
                nodes.push(Node::Instruction(at));
                at += 1;
            }
        }
    }
    Some((nodes, true))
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
        self.forward_nodes(guest, instructions, nodes, &entries)
    }

    fn forward_nodes(
        &mut self,
        guest: &Guest,
        instructions: &[Inst],
        nodes: &[Node],
        entries: &BTreeSet<usize>,
    ) -> Result<(), Error> {
        let mut cursor = 0;
        while cursor < nodes.len() {
            let node = &nodes[cursor];
            cursor += 1;
            match node {
                Node::Instruction(index) => {
                    let next = match nodes.get(cursor) {
                        Some(Node::Instruction(next)) if !entries.contains(next) => Some(*next),
                        _ => None,
                    };
                    cursor += self.guest_instruction(guest, instructions, *index, next)? - 1;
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
                    self.forward_nodes(guest, instructions, body, entries)?;
                    if *falls {
                        self.module.branch(merge);
                    }
                    self.module.label_id(merge);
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
