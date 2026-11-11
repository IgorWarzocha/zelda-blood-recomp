//! Structured source regions and single-latch natural loops, without a PC loop.
//! Irreducible regions and unresolved indirect control retain the dispatcher.
use super::*;

pub(super) enum Node {
    Instruction(usize),
    Skip {
        guard: Guard,
        body: Vec<Node>,
        falls: bool,
    },
    Exit(Guard),
    Kill(Guard),
    Loop {
        body: Vec<Node>,
        falls: bool,
    },
    Break(Guard),
}

pub(super) fn plan(instructions: &[Inst]) -> Option<(Vec<Node>, bool)> {
    let mut loops = std::collections::BTreeMap::<usize, Option<usize>>::new();
    for (index, instruction) in instructions.iter().enumerate() {
        if let Inst::Branch { target, guard } = *instruction {
            if target <= index && guard.is_always() {
                loops
                    .entry(target)
                    .and_modify(|latch| *latch = None)
                    .or_insert(Some(index));
            }
        }
    }
    region(instructions, 0, instructions.len(), &loops, None, None)
}

fn natural_loop(
    instructions: &[Inst],
    loops: &std::collections::BTreeMap<usize, Option<usize>>,
    header: usize,
    latch: usize,
) -> bool {
    for (index, instruction) in instructions.iter().enumerate() {
        if let Inst::Branch { target, .. } = *instruction {
            // Side entries cannot inherit a structured loop's dominance.
            if (index < header || index > latch) && target > header && target <= latch {
                return false;
            }
        }
    }
    for (&inner, &inner_latch) in loops {
        if header < inner && inner <= latch && inner_latch.is_some_and(|end| end > latch) {
            return false;
        }
    }
    true
}

fn region(
    instructions: &[Inst],
    mut at: usize,
    end: usize,
    loops: &std::collections::BTreeMap<usize, Option<usize>>,
    loop_exit: Option<usize>,
    suppressed: Option<usize>,
) -> Option<(Vec<Node>, bool)> {
    let mut nodes = Vec::new();
    while at < end {
        if suppressed != Some(at) {
            if let Some(latch) = loops
                .get(&at)
                .copied()
                .flatten()
                .filter(|&latch| latch < end)
            {
                if !natural_loop(instructions, loops, at, latch) {
                    return None;
                }
                let (body, falls) =
                    region(instructions, at, latch, loops, Some(latch + 1), Some(at))?;
                nodes.push(Node::Loop { body, falls });
                at = latch + 1;
                continue;
            }
        }
        match instructions[at] {
            Inst::Branch { target, guard } => {
                if Some(target) == loop_exit {
                    nodes.push(Node::Break(guard));
                    if guard.is_always() {
                        return Some((nodes, false));
                    }
                    at += 1;
                    continue;
                }
                if target <= at || target > end {
                    return None;
                }
                if guard.is_always() {
                    at = target;
                    continue;
                }
                let (body, falls) =
                    region(instructions, at + 1, target, loops, loop_exit, suppressed)?;
                nodes.push(Node::Skip { guard, body, falls });
                at = target;
            }
            Inst::Indirect { .. } => return None,
            Inst::Exit { guard } => {
                nodes.push(Node::Exit(guard));
                if guard.is_always() {
                    return Some((nodes, false));
                }
                at += 1;
            }
            Inst::Kill { guard } => {
                nodes.push(Node::Kill(guard));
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
        loop_exit: Option<u32>,
    ) -> Result<(), Error> {
        for node in nodes {
            match node {
                Node::Instruction(index) => {
                    if let Some(native) = &mut self.native {
                        native.site = *index as u32 * 16;
                        native.instruction = Some(guest.words[*index]);
                    }
                    self.inst(guest.stage, &instructions[*index])?;
                }
                Node::Skip { guard, body, falls } => {
                    let condition = self.guard(*guard);
                    let merge = self.module.id();
                    let run = self.module.id();
                    self.module.selection_merge(merge);
                    self.module.branch_cond(condition, merge, run);
                    self.module.label_id(run);
                    self.forward_flow(guest, instructions, body, loop_exit)?;
                    if *falls {
                        self.module.branch(merge);
                    }
                    self.module.label_id(merge);
                }
                Node::Loop { body, falls } => {
                    let header = self.module.id();
                    let run = self.module.id();
                    let continuing = self.module.id();
                    let merge = self.module.id();
                    self.module.branch(header);
                    self.module.label_id(header);
                    self.module.loop_merge(merge, continuing);
                    self.module.branch(run);
                    self.module.label_id(run);
                    self.forward_flow(guest, instructions, body, Some(merge))?;
                    if *falls {
                        self.module.branch(continuing);
                    }
                    self.module.label_id(continuing);
                    self.module.branch(header);
                    self.module.label_id(merge);
                }
                Node::Break(guard) => {
                    let target = loop_exit.expect("planned loop exit");
                    if guard.is_always() {
                        self.module.branch(target);
                    } else {
                        let condition = self.guard(*guard);
                        let fall = self.module.id();
                        self.module.selection_merge(fall);
                        self.module.branch_cond(condition, target, fall);
                        self.module.label_id(fall);
                    }
                }
                Node::Exit(guard) | Node::Kill(guard) => {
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
                    if matches!(node, Node::Exit(_)) {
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
