//! Declared non-fallthrough successors of an admitted guest entry.
//!
//! The loader's function table is not a catalogue of internal labels. A
//! computed branch may reach those labels without re-entering the dispatcher.
use super::a64::ir::{Control, Insn};
use super::patch::{Patch, Projection};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Default)]
pub struct Continuations {
    indirect: BTreeMap<u64, IndirectTargets>,
    setjmp: BTreeMap<u64, u64>,
    longjmp: BTreeSet<u64>,
    spins: BTreeMap<u64, u64>,
    pub(super) patches: BTreeMap<u64, Patch>,
    pub(super) projection: Option<Projection>,
}

#[derive(Clone, Debug)]
pub enum IndirectTargets {
    /// Proven cases in this entry. Other addresses dispatch normally.
    Cases(Vec<u64>),
    /// The original computed-branch fallback accepts any word in the entry.
    EntireEntry,
}

impl Continuations {
    pub fn patch(&mut self, pc: u64, patch: Patch) -> Result<(), String> {
        if patch.replacements.is_empty() || self.patches.insert(pc, patch).is_some() {
            return Err(format!("missing or duplicate patch alternative at {pc:#x}"));
        }
        Ok(())
    }

    pub fn project(&mut self, projection: Projection) -> Result<(), String> {
        if self.projection.replace(projection).is_some() {
            return Err("multiple projection records in one entry".into());
        }
        Ok(())
    }

    pub fn setjmp(&mut self, pc: u64, target: u64) -> Result<(), String> {
        insert_site(&mut self.setjmp, pc, target)
    }

    pub fn longjmp(&mut self, pc: u64) -> Result<(), String> {
        if !self.longjmp.insert(pc) {
            return Err(format!("duplicate longjmp site at {pc:#x}"));
        }
        Ok(())
    }

    pub fn spin(&mut self, pc: u64, target: u64) -> Result<(), String> {
        insert_site(&mut self.spins, pc, target)
    }

    pub(super) fn setjmp_target(&self, pc: u64) -> Option<u64> {
        self.setjmp.get(&pc).copied()
    }

    pub(super) fn is_longjmp(&self, pc: u64) -> bool {
        self.longjmp.contains(&pc)
    }

    pub(super) fn spin_target(&self, pc: u64) -> Option<u64> {
        self.spins.get(&pc).copied()
    }

    pub(super) fn resume_sites<'a>(
        &'a self,
        insns: &'a BTreeMap<u64, Insn>,
    ) -> impl Iterator<Item = u64> + 'a {
        self.setjmp
            .keys()
            .filter(|pc| insns.contains_key(pc))
            .map(|pc| pc + 4)
    }

    pub(super) fn has_special(&self) -> bool {
        self.has_indirect()
            || !self.setjmp.is_empty()
            || !self.longjmp.is_empty()
            || !self.spins.is_empty()
            || !self.patches.is_empty()
            || self.projection.is_some()
    }

    pub(super) fn has_indirect(&self) -> bool {
        !self.indirect.is_empty()
    }

    pub fn insert(&mut self, site: u64, targets: IndirectTargets) -> Result<(), String> {
        if self.indirect.insert(site, targets).is_some() {
            return Err(format!("duplicate computed branch at {site:#x}"));
        }
        Ok(())
    }

    pub(super) fn validate(&self, entry: u64, end: u64) -> Result<(), String> {
        let valid = |pc: u64| pc >= entry && pc < end && pc % 4 == 0;
        for &site in self
            .setjmp
            .keys()
            .chain(&self.longjmp)
            .chain(self.spins.keys())
            .chain(self.patches.keys())
            .chain(self.projection.iter().map(|p| &p.pc))
        {
            if !valid(site) {
                return Err(format!("special continuation {site:#x} outside its entry"));
            }
        }
        if let Some(p) = &self.projection {
            if self.has_indirect()
                || !self.setjmp.is_empty()
                || p.vector >= 31
                || [p.manager, p.index, p.view, p.kind]
                    .into_iter()
                    .any(|r| r >= 31)
                || self.patches.contains_key(&p.pc)
            {
                return Err(format!("invalid projection owner at {:#x}", p.pc));
            }
        }
        for &site in self.patches.keys() {
            if self.setjmp.contains_key(&site)
                || self.longjmp.contains(&site)
                || self.indirect.contains_key(&site)
                || self.spins.contains_key(&site)
            {
                return Err(format!("patch at {site:#x} overlaps a control site"));
            }
        }
        for (&site, &head) in &self.spins {
            if !valid(head) || head > site {
                return Err(format!("spin gate {site:#x} has invalid head {head:#x}"));
            }
        }
        for &site in &self.longjmp {
            if self.indirect.contains_key(&site) {
                return Err(format!("longjmp {site:#x} also declares computed targets"));
            }
        }
        for (&site, targets) in &self.indirect {
            if !valid(site) {
                return Err(format!("computed branch {site:#x} outside its entry"));
            }
            if let IndirectTargets::Cases(cases) = targets {
                if cases.is_empty()
                    || cases.iter().any(|&pc| !valid(pc))
                    || cases.windows(2).any(|w| w[0] >= w[1])
                {
                    return Err(format!("invalid case list at {site:#x}"));
                }
            }
        }
        Ok(())
    }

    pub(super) fn at(&self, pc: u64) -> Option<&IndirectTargets> {
        self.indirect.get(&pc)
    }

    pub(super) fn entire_entry(&self, insns: &BTreeMap<u64, Insn>) -> bool {
        self.indirect.iter().any(|(pc, targets)| {
            insns.contains_key(pc) && matches!(targets, IndirectTargets::EntireEntry)
        })
    }
}

fn insert_site(map: &mut BTreeMap<u64, u64>, pc: u64, value: u64) -> Result<(), String> {
    if map.insert(pc, value).is_some() {
        return Err(format!("duplicate continuation site {pc:#x}"));
    }
    Ok(())
}

pub(super) enum Successors<'a> {
    Direct([Option<u64>; 2]),
    Cases(&'a [u64]),
    EntireEntry { start: u64, end: u64 },
}

impl Successors<'_> {
    pub(super) fn for_each(self, mut f: impl FnMut(u64)) {
        match self {
            Self::Direct(edges) => edges.into_iter().flatten().for_each(f),
            Self::Cases(cases) => cases.iter().copied().for_each(f),
            Self::EntireEntry { start, end } => (start..end).step_by(4).for_each(&mut f),
        }
    }
}

pub(super) fn successors<'a>(
    insn: &Insn,
    continuations: &'a Continuations,
    start: u64,
    end: u64,
) -> Successors<'a> {
    use Successors::*;
    Direct(match insn.control() {
        Control::Jump(t) => [Some(t), None],
        Control::JumpIf(t) => [Some(t), Some(insn.next())],
        Control::Fallthrough | Control::Call(_) | Control::CallIndirect => {
            [Some(insn.next()), None]
        }
        Control::JumpIndirect => match continuations.at(insn.addr) {
            Some(IndirectTargets::Cases(cases)) => return Cases(cases),
            Some(IndirectTargets::EntireEntry) => return EntireEntry { start, end },
            None => [None, None],
        },
        Control::Return | Control::Undefined => [None, None],
    })
}
