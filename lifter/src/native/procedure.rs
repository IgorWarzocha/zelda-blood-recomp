//! One original procedure can own several independently callable fragments.
//! Only continuations to an original admitted entry may cross a fragment seam.
use super::{
    a64::ir::{Control, Expr, Insn, Stmt},
    control::Continuations,
    discover::{CodeSpace, discover_continuations},
    emit::{Emitter, user_trap},
    routes::BoundRoutes,
    writeback::CpuFields,
};
use cranelift_codegen::ir::{Block, FuncRef, InstBuilder, Value};
use cranelift_frontend::Switch;
use std::collections::{BTreeMap, BTreeSet};
use std::mem::offset_of;

pub struct Procedure {
    pub(super) instructions: BTreeMap<u64, Insn>,
    entries: Vec<u64>,
    fragment_instructions: Vec<usize>,
    seams: BTreeSet<(u64, u64)>,
    seam_targets: BTreeSet<u64>,
    indirect: BTreeMap<u64, Vec<u64>>,
}

impl Procedure {
    /// `entries` is the original consecutive public inventory, not a set of
    /// inferred successor labels. An unsupported proof keeps the fragments.
    pub fn prove(
        space: &CodeSpace<'_>,
        entries: &[u64],
        end: u64,
        fragment_end: u64,
        controls: &BTreeMap<u64, Continuations>,
    ) -> Result<Self, String> {
        if entries.len() < 2
            || entries.windows(2).any(|w| w[0] >= w[1])
            || *entries.last().unwrap() >= end
            || end > fragment_end
            || end - entries[0] > u64::from(u32::MAX)
        {
            return Err("invalid procedure fragment inventory".into());
        }
        let mut instructions = BTreeMap::new();
        let mut fragment_instructions = Vec::with_capacity(entries.len());
        let mut seams = BTreeSet::new();
        let mut seam_targets = BTreeSet::new();
        let ordinary = Continuations::default();
        for (i, &entry) in entries.iter().enumerate() {
            if controls.get(&entry).is_some_and(Continuations::has_special) {
                return Err(format!("special continuation at {entry:#x}"));
            }
            let limit = entries.get(i + 1).copied().unwrap_or(fragment_end);
            let fragment = discover_continuations(space, entry, limit, &ordinary)?;
            fragment_instructions.push(fragment.len());
            for insn in fragment.values() {
                if insn.addr >= end {
                    return Err(format!(
                        "fragment reaches beyond original extent at {:#x}",
                        insn.addr
                    ));
                }
                let targets = match insn.control() {
                    Control::Jump(t) => [Some(t), None],
                    Control::JumpIf(t) => [Some(t), Some(insn.next())],
                    Control::Fallthrough | Control::Call(_) | Control::CallIndirect => {
                        [Some(insn.next()), None]
                    }
                    // An unresolved BR remains a full ordinary dispatch,
                    // even when its live target is another entry of this owner.
                    _ => [None, None],
                };
                for target in targets.into_iter().flatten() {
                    if (entry..limit).contains(&target) || !(entries[0]..end).contains(&target) {
                        continue;
                    }
                    if entries.binary_search(&target).is_err() {
                        return Err(format!(
                            "edge {:#x} enters a foreign fragment without a public entry: {target:#x}",
                            insn.addr
                        ));
                    }
                    seams.insert((insn.addr, target));
                    seam_targets.insert(target);
                }
            }
            instructions.extend(fragment);
        }
        let indirect = local_indirect_candidates(&instructions, entries);
        for (&source, targets) in &indirect {
            seams.extend(targets.iter().map(|&target| (source, target)));
            seam_targets.extend(targets);
        }
        if seams.is_empty() {
            return Err("procedure has no qualified local continuations".into());
        }
        Ok(Self {
            instructions,
            entries: entries.to_vec(),
            fragment_instructions,
            seams,
            seam_targets,
            indirect,
        })
    }

    pub fn entries(&self) -> &[u64] {
        &self.entries
    }

    pub fn fragment_coverage(&self) -> impl Iterator<Item = (u64, usize)> + '_ {
        self.entries
            .iter()
            .copied()
            .zip(self.fragment_instructions.iter().copied())
    }

    pub fn seam_count(&self) -> usize {
        self.seams.len()
    }

    pub fn compared_indirect_sites(&self) -> usize {
        self.indirect.len()
    }

    pub(super) fn indirect_candidates(&self, pc: u64) -> &[u64] {
        self.indirect.get(&pc).map_or(&[], Vec::as_slice)
    }

    pub(super) fn is_seam(&self, source: u64, target: u64) -> bool {
        self.seams.contains(&(source, target))
    }

    pub(super) fn seam_targets(&self) -> impl Iterator<Item = u64> + '_ {
        self.seam_targets.iter().copied()
    }

    pub(super) fn selector(&self, pc: u64) -> u32 {
        u32::try_from(pc - self.entries[0]).expect("proved procedure selector extent")
    }

    pub(super) fn enter(
        &self,
        e: &mut Emitter<'_, '_>,
        selector: Value,
        blocks: &BTreeMap<u64, Block>,
    ) {
        let unknown = e.b.create_block();
        let mut select = Switch::new();
        for &pc in self.entries() {
            // Public entry has already passed dispatch. No second probe.
            select.set_entry(u128::from(self.selector(pc)), blocks[&pc]);
        }
        select.emit(e.b, selector, unknown);
        e.b.switch_to_block(unknown);
        e.b.ins().trap(user_trap());
    }
}

fn local_indirect_candidates(
    instructions: &BTreeMap<u64, Insn>,
    entries: &[u64],
) -> BTreeMap<u64, Vec<u64>> {
    const MAX_CANDIDATES: usize = 4;
    let mut names = BTreeMap::<u8, BTreeSet<u64>>::new();
    for insn in instructions.values() {
        if insn.word & 0x9f00_0000 == 0x1000_0000 // ADR
            && let [Stmt::SetReg(reg, Expr::Const(pc))] = insn.stmts.as_slice()
            && entries.binary_search(pc).is_ok()
        {
            names.entry(*reg).or_default().insert(*pc);
        }
    }
    // ADR nominates profitable destinations, not a complete target set.
    // Every match is to an original public entry and still polls admission;
    // on any other live value the exact ordinary BR executes.
    instructions
        .values()
        .filter_map(|insn| {
            let [Stmt::JumpIndirect(Expr::Reg(reg))] = insn.stmts.as_slice() else {
                return None;
            };
            let targets = names.get(reg)?;
            (targets.len() <= MAX_CANDIDATES)
                .then(|| (insn.addr, targets.iter().copied().collect()))
        })
        .collect()
}

impl Emitter<'_, '_> {
    pub(super) fn guarded_continuation(
        &mut self,
        pc: u64,
        next: Block,
        dirty: &CpuFields,
        admit: FuncRef,
        bound: Option<&BoundRoutes>,
    ) {
        let target = self.iconst(pc);
        let probe = self.b.ins().call(admit, &[target]);
        let admitted = self.b.inst_results(probe)[0];
        let active = self.b.create_block();
        let declined = self.b.create_block();
        self.b.set_cold_block(declined);
        self.b.ins().brif(admitted, active, &[], declined, &[]);
        self.b.switch_to_block(active);
        self.store_cpu(offset_of!(crate::cpu_abi::Cpu, pc), target);
        self.b.ins().jump(next, &[]);
        self.b.switch_to_block(declined);
        // Only the ordinary dispatcher may enter the host, see published
        // registers, redirect PC, or grant a fresh scheduling horizon.
        self.tail_exit(
            target,
            dirty,
            bound.and_then(|r| r.entries.get(&pc).copied()),
        );
    }
}
