use crate::decode::{Guard, Inst};

#[derive(Clone, Copy)]
pub(crate) enum Term {
    Fall(usize),
    Exit {
        guard: Guard,
        fall: usize,
    },
    Kill {
        guard: Guard,
        fall: usize,
    },
    Jump {
        target: usize,
        fall: usize,
        guard: Guard,
    },
    Indirect {
        reg: u8,
        guard: Guard,
        fall: usize,
    },
}

pub(crate) struct Step {
    pub index: usize,
    pub term: Term,
    pub body_end: usize,
}

pub(crate) fn steps(insts: &[Inst]) -> Vec<Step> {
    let indirect = insts
        .iter()
        .any(|inst| matches!(inst, Inst::Indirect { .. }));
    let mut leaders = std::collections::BTreeSet::from([0, insts.len()]);
    for (index, inst) in insts.iter().enumerate() {
        if indirect {
            leaders.insert(index);
        }
        match inst {
            Inst::Branch { target, .. } => {
                leaders.insert(*target);
                leaders.insert(index + 1);
            }
            Inst::Exit { .. } | Inst::Kill { .. } | Inst::Indirect { .. } => {
                leaders.insert(index + 1);
            }
            _ => {}
        }
    }
    let leaders: Vec<_> = leaders.into_iter().filter(|&i| i <= insts.len()).collect();
    leaders
        .windows(2)
        .filter(|range| range[0] < range[1])
        .map(|range| {
            let start = range[0];
            let end = range[1];
            let index = end - 1;
            let (term, body_end) = match insts[index] {
                Inst::Exit { guard } => Step {
                    index,
                    term: Term::Exit {
                        guard,
                        fall: index + 1,
                    },
                    body_end: index,
                },
                Inst::Kill { guard, .. } => Step {
                    index,
                    term: Term::Kill {
                        guard,
                        fall: index + 1,
                    },
                    body_end: index,
                },
                Inst::Branch { target, guard } => Step {
                    index,
                    term: Term::Jump {
                        target,
                        fall: index + 1,
                        guard,
                    },
                    body_end: index,
                },
                Inst::Indirect { reg, guard } => Step {
                    index,
                    term: Term::Indirect {
                        reg,
                        guard,
                        fall: end,
                    },
                    body_end: index,
                },
                _ => Step {
                    index,
                    term: Term::Fall(index + 1),
                    body_end: end,
                },
            }
            .parts();
            Step {
                index: start,
                term,
                body_end,
            }
        })
        .collect()
}

impl Step {
    fn parts(self) -> (Term, usize) {
        (self.term, self.body_end)
    }
}
