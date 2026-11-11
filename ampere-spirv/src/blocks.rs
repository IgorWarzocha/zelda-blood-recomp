use crate::decode::{Guard, Inst};

#[derive(Clone, Copy)]
pub(crate) enum Term {
    Fall(usize),
    Exit,
    Kill(Guard),
    Jump {
        target: usize,
        fall: usize,
        guard: Guard,
    },
    Indirect {
        reg: u8,
    },
}

pub(crate) struct Step {
    pub index: usize,
    pub term: Term,
    pub body: bool,
}

pub(crate) fn steps(insts: &[Inst]) -> Vec<Step> {
    insts
        .iter()
        .enumerate()
        .map(|(index, inst)| match *inst {
            Inst::Exit => Step {
                index,
                term: Term::Exit,
                body: false,
            },
            Inst::Kill { guard, .. } => Step {
                index,
                term: Term::Kill(guard),
                body: false,
            },
            Inst::Branch { target, guard } => Step {
                index,
                term: Term::Jump {
                    target,
                    fall: index + 1,
                    guard,
                },
                body: false,
            },
            Inst::Indirect { reg, .. } => Step {
                index,
                term: Term::Indirect { reg },
                body: false,
            },
            _ => Step {
                index,
                term: Term::Fall(index + 1),
                body: true,
            },
        })
        .collect()
}
