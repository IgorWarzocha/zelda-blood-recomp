use crate::decode::{BranchGuard, Guard, Inst};
mod chains;
pub(crate) use chains::Chains;
mod constant_targets;
pub(crate) use constant_targets::{ConstantTargets, Qualified as QualifiedTargets};
mod returns;
pub(crate) use returns::{Call, calls};
pub(crate) use returns::preserves as preserves_gpr;
pub(crate) mod edges;
mod shared;
pub(crate) use shared::{BarrierSites, barriers};

#[derive(Clone, Copy)]
pub(crate) enum Term {
    Fall(usize),
    Exit {
        guard: Guard,
        condition: Guard,
        fall: usize,
    },
    Kill {
        guard: Guard,
        fall: usize,
    },
    Jump {
        target: usize,
        fall: usize,
        guard: BranchGuard,
    },
    Indirect {
        reg: u8,
        uniform: bool,
        guard: Guard,
        fall: usize,
    },
}

pub(crate) struct Step {
    pub index: usize,
    pub term: Term,
    pub body_end: usize,
}

pub(crate) struct Plan {
    pub steps: Vec<Step>,
    pub instruction_dispatch: bool,
    pub constant_targets: Option<ConstantTargets>,
    pub chains: Chains,
}

pub(crate) fn plan(
    words: &[crate::instruction::Word],
    insts: &[Inst],
    calls: Option<&std::collections::BTreeMap<usize, Call>>,
    constant_targets: Option<ConstantTargets>,
    extra_entries: impl Iterator<Item = usize>,
) -> Plan {
    let indirect = calls.is_none() && constant_targets.is_none();
    let extra_entries: Vec<_> = extra_entries.collect();
    let mut leaders = std::collections::BTreeSet::from([0, insts.len()]);
    leaders.extend(extra_entries.iter().copied());
    if let Some(targets) = &constant_targets {
        leaders.extend(targets.entries().iter().copied());
    }
    if let Some(calls) = calls {
        leaders.extend(calls.keys().map(|call| call + 1));
    }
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
    let steps: Vec<_> = leaders
        .windows(2)
        .filter(|range| range[0] < range[1])
        .map(|range| {
            let start = range[0];
            let end = range[1];
            let index = end - 1;
            let (term, body_end) = match insts[index] {
                Inst::Exit { guard, condition } => Step {
                    index,
                    term: Term::Exit {
                        guard,
                        condition,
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
                Inst::Indirect {
                    reg,
                    uniform,
                    guard,
                } => Step {
                    index,
                    term: Term::Indirect {
                        reg,
                        uniform,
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
        .collect();
    let chains = Chains::prove(
        words,
        &steps,
        calls,
        constant_targets.as_ref(),
        &extra_entries,
    );
    Plan {
        steps,
        instruction_dispatch: indirect,
        constant_targets,
        chains,
    }
}

impl Step {
    fn parts(self) -> (Term, usize) {
        (self.term, self.body_end)
    }
}
