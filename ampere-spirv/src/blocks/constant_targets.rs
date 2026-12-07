//! Closed indirect entries from the source-owned immutable C1 bank.
use super::returns::{preserves, preserves_upred, preserves_ur};
use crate::{decode::Inst, instruction::Word, program::Guest};
use std::collections::BTreeSet;

mod bounded;
pub(crate) use bounded::Qualified;

const MAX_SUCCESSORS: usize = 16384;

pub(crate) struct ConstantTargets {
    sites: Vec<usize>,
    targets: Vec<usize>,
    qualified: Option<Qualified>,
}

impl ConstantTargets {
    pub(crate) fn prove(guest: &Guest, code: &[u8], insts: &[Inst]) -> Option<Self> {
        if guest.words.len() != insts.len() || insts.is_empty() {
            return None;
        }
        // Bare CALL.REL.NOINC pushes no return address. Its guarded direct
        // target and false-predicate continuation remain ordinary block entries.
        // Other modes retain unknown-entry dispatch; every actual indirect,
        // including RET, must still pass the complete C1-load proof below.
        if guest.words.iter().any(|word| {
            word.opcode() == 0x944
                && (word.word(0) & !0xf000 != 0x944 || word.word(2) & !0x3_ffff != 0x03c0_0000)
        }) {
            return None;
        }
        let lo = guest.info.constants_offset as usize;
        let hi = lo.checked_add(guest.info.constants_bytes as usize)?;
        let constants = code.get(lo..hi)?;
        if constants.is_empty() {
            return None;
        }
        // The native C1 ABI binds this exact immutable source slice. Keep the
        // executed aligned u32 load, including its guards and zero on failure.
        // BRX itself shifts away the low four bits; it does not test alignment.
        let mut targets = BTreeSet::from([0]);
        targets.extend(constants.chunks_exact(4).filter_map(|bytes| {
            let target = (u32::from_le_bytes(bytes.try_into().unwrap()) >> 4) as usize;
            (target < insts.len()).then_some(target)
        }));
        let mut entries = targets.clone();
        entries.extend(insts.iter().filter_map(|inst| match inst {
            Inst::Branch { target, .. } => Some(*target),
            _ => None,
        }));
        let mut sites = Vec::new();
        for (at, inst) in insts.iter().enumerate() {
            let Inst::Indirect {
                reg,
                uniform,
                guard,
            } = *inst
            else {
                continue;
            };
            let op = guest.words[at].opcode();
            let valid_brx = op == 0x949 && !uniform && reg != 255;
            let valid_brxu = op == 0x958 && uniform && reg < 63;
            if (!valid_brx && !valid_brxu) || !guard.is_always() {
                return None;
            }
            let mut load = None;
            for before in (0..at).rev() {
                if (!uniform && source_load(guest.words[before], reg))
                    || (uniform && source_uload(guest.words[before], reg))
                {
                    load = Some(before);
                    break;
                }
                // Reject redefinitions, unknown effects and every crossing
                // control edge. Earlier indirects also bound this backward scan.
                let kept = if uniform {
                    preserves_ur(&insts[before], reg)
                } else {
                    preserves(&insts[before], reg)
                };
                if !kept {
                    break;
                }
            }
            let load = load?;
            if entries.range(load + 1..at + 1).next().is_some() {
                return None;
            }
            sites.push(at);
        }
        // This is a joint closed-entry proof: the initial entry, every direct
        // target and every possible C1 result pass through each selected load.
        // No first indirect can bypass its load, and none can create such an
        // entry later. Unknown indirect classes reject the entire certificate.
        // Bound successor expansion without truncating a single candidate.
        if sites.is_empty() || sites.len().checked_mul(targets.len())? > MAX_SUCCESSORS {
            return None;
        }
        let qualified = Qualified::prove(guest, insts, constants, &sites, &entries);
        Some(Self {
            qualified,
            sites,
            targets: targets.into_iter().collect(),
        })
    }

    pub(crate) fn entries(&self) -> &[usize] {
        &self.targets
    }

    pub(crate) fn at(&self, site: usize) -> Option<&[usize]> {
        self.sites.binary_search(&site).ok().map(|_| self.entries())
    }

    pub(crate) fn qualified(&self) -> Option<&Qualified> {
        self.qualified.as_ref()
    }

    pub(crate) fn retained_bytes(&self) -> usize {
        ((self.sites.capacity() + self.targets.capacity()) * std::mem::size_of::<usize>())
            .saturating_add(self.qualified.as_ref().map_or(0, Qualified::retained_bytes))
    }
}

fn source_load(word: Word, register: u8) -> bool {
    word.opcode() == 0xb82
        && word.predicate() == 7
        && word.bits(16, 8) == u32::from(register)
        && word.bits(54, 5) == 1
        && word.bits(73, 3) == 4
        && word.bits(78, 2) == 0
}

fn source_uload(word: Word, register: u8) -> bool {
    word.opcode() == 0xabb
        && word.predicate() == 7
        && word.bits(16, 6) == u32::from(register)
        && word.bits(54, 5) == 1
        && word.bits(73, 3) == 4
        && word.bits(78, 2) == 0
}
