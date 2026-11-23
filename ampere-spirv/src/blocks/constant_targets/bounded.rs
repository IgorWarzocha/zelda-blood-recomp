//! A bounded source-table domain, conditional on the immutable C1 descriptor.
use super::{MAX_SUCCESSORS, preserves, source_load};
use crate::{
    decode::{Alu, Dest, Inst, Operand, Val},
    program::Guest,
};
use std::{collections::BTreeSet, mem::size_of};

pub(crate) struct Qualified {
    sites: Vec<(usize, Vec<usize>)>,
    bytes: u32,
    loads: Vec<u32>,
}

#[derive(Clone, Copy)]
struct Domain {
    first: u32,
    last: u32,
    stride: u32,
    definition: usize,
}

impl Qualified {
    pub(super) fn prove(
        guest: &Guest,
        instructions: &[Inst],
        constants: &[u8],
        sites: &[usize],
        entries: &BTreeSet<usize>,
    ) -> Option<Self> {
        let mut proved = Vec::with_capacity(sites.len());
        let mut loads = Vec::with_capacity(sites.len());
        let mut bytes = 0;
        let mut successors = 0usize;
        for &at in sites {
            let Inst::Indirect { reg, .. } = instructions[at] else {
                return None;
            };
            let load = (0..at).rev().find(|&before| {
                source_load(guest.words[before], reg) || !preserves(&instructions[before], reg)
            })?;
            let word = guest.words[load];
            if !source_load(word, reg) {
                return None;
            }
            let domain = domain(guest, instructions, load, word.bits(24, 8) as u8, 0)?;
            // No direct or source-table entry may bypass the definition. The
            // unqualified certificate includes the failing load's zero path.
            if entries
                .range(domain.definition + 1..at + 1)
                .next()
                .is_some()
            {
                return None;
            }
            let offset = i64::from(word.bits(38, 16) as i16);
            let first = u32::try_from(i64::from(domain.first) + offset).ok()?;
            let last = u32::try_from(i64::from(domain.last) + offset).ok()?;
            let end = last.checked_add(4)?;
            if end as usize > constants.len()
                || first % 4 != 0
                || (first != last && domain.stride % 4 != 0)
            {
                return None;
            }
            let count = (u64::from(last - first) / u64::from(domain.stride)) + 1;
            successors = successors.checked_add(usize::try_from(count).ok()?)?;
            if successors > MAX_SUCCESSORS {
                return None;
            }
            let mut targets = BTreeSet::new();
            for index in 0..count {
                let byte = (u64::from(first) + index * u64::from(domain.stride)) as usize;
                let value = u32::from_le_bytes(constants[byte..byte + 4].try_into().ok()?);
                let target = (value >> 4) as usize;
                if target >= instructions.len() {
                    return None;
                }
                targets.insert(target);
            }
            bytes = bytes.max(end);
            loads.push(u32::try_from(load.checked_mul(16)?).ok()?);
            proved.push((at, targets.into_iter().collect()));
        }
        loads.sort_unstable();
        loads.dedup();
        (!proved.is_empty()).then_some(Self {
            sites: proved,
            bytes,
            loads,
        })
    }

    pub(crate) fn at(&self, site: usize) -> Option<&[usize]> {
        self.sites
            .binary_search_by_key(&site, |(at, _)| *at)
            .ok()
            .map(|index| self.sites[index].1.as_slice())
    }

    pub(crate) fn edges(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.sites
            .iter()
            .flat_map(|(at, targets)| targets.iter().map(move |target| (*at, *target)))
    }

    pub(crate) fn bytes(&self) -> u32 {
        self.bytes
    }

    pub(crate) fn loads(&self) -> &[u32] {
        &self.loads
    }

    pub(super) fn retained_bytes(&self) -> usize {
        self.sites.capacity() * size_of::<(usize, Vec<usize>)>()
            + self.loads.capacity() * size_of::<u32>()
            + self
                .sites
                .iter()
                .map(|(_, values)| values.capacity() * size_of::<usize>())
                .sum::<usize>()
    }
}

fn immediate(operand: Operand) -> Option<u32> {
    match operand {
        Operand {
            val: Val::Imm(value),
            abs: false,
            neg: false,
        } => Some(value),
        Operand {
            val: Val::Reg(255),
            abs: false,
            neg: false,
        } => Some(0),
        _ => None,
    }
}

fn domain(
    guest: &Guest,
    instructions: &[Inst],
    at: usize,
    register: u8,
    depth: usize,
) -> Option<Domain> {
    if register == 255 {
        return Some(Domain {
            first: 0,
            last: 0,
            stride: 1,
            definition: at,
        });
    }
    if depth == 16 {
        return None;
    }
    for before in (0..at).rev() {
        let word = guest.words[before];
        let instruction = &instructions[before];
        match *instruction {
            Inst::Alu {
                dest: Dest::Reg(dest),
                op:
                    Alu::IMnmx {
                        signed: false,
                        select,
                    },
                a,
                b,
                guard,
                ..
            } if dest == register && guard.is_always() && select.is_always() => {
                // An unsigned minimum is bounded even when the other operand
                // is arbitrary. Preserve its actual arithmetic and predicate.
                let limit = [immediate(a), immediate(b)].into_iter().flatten().min()?;
                return Some(Domain {
                    first: 0,
                    last: limit,
                    stride: 1,
                    definition: before,
                });
            }
            Inst::Native { guard, .. }
                if word.opcode() == 0x819
                    && guard.is_always()
                    && word.bits(16, 8) == u32::from(register)
                    && word.word(2) == 0x0000_06ff
                    && word.word(1) < 32 =>
            {
                // SHF.L.U32 with a zero high word, immediate shift and low
                // result is a left shift. Reject wrap instead of narrowing it.
                let shift = word.word(1);
                let value = domain(
                    guest,
                    instructions,
                    before,
                    word.bits(24, 8) as u8,
                    depth + 1,
                )?;
                if value.last > u32::MAX >> shift {
                    return None;
                }
                return Some(Domain {
                    first: value.first << shift,
                    last: value.last << shift,
                    stride: value.stride.checked_mul(1u32 << shift)?,
                    definition: value.definition,
                });
            }
            _ => {}
        }
        if !preserves(instruction, register) {
            return None;
        }
    }
    None
}
