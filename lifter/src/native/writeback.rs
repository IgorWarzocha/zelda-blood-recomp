//! Private Cpu fields that may differ from memory at each region edge.
use super::Procedure;
use super::a64::ir::{Control, Insn, Stmt};
use super::leaf::LeafCall;
use super::register_effects::written_fields;
use std::collections::{BTreeMap, VecDeque};

const FIELD_BYTES: usize = 8;
const WORDS: usize = size_of::<cpu::Cpu>().div_ceil(64 * FIELD_BYTES);

/// Offsets belong to the immutable Cpu ABI, not a per-entry catalogue.
/// Preserve ascending publication order and independent vector halves.
#[derive(Clone, Copy, Default)]
pub(super) struct CpuFields([u64; WORDS]);

impl CpuFields {
    fn bit(off: usize) -> (usize, u64) {
        assert!(off.is_multiple_of(FIELD_BYTES) && off < size_of::<cpu::Cpu>());
        let bit = off / FIELD_BYTES;
        (bit / 64, 1 << (bit % 64))
    }

    pub fn contains(self, off: usize) -> bool {
        let (word, mask) = Self::bit(off);
        self.0[word] & mask != 0
    }

    pub fn insert(&mut self, off: usize) {
        let (word, bit) = Self::bit(off);
        self.0[word] |= bit;
    }

    pub fn remove(&mut self, off: usize) {
        let (word, bit) = Self::bit(off);
        self.0[word] &= !bit;
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn len(self) -> usize {
        self.0.iter().map(|word| word.count_ones() as usize).sum()
    }

    pub fn iter(self) -> impl Iterator<Item = usize> {
        self.0
            .into_iter()
            .enumerate()
            .flat_map(|(index, mut word)| {
                std::iter::from_fn(move || {
                    if word == 0 {
                        return None;
                    }
                    let bit = word.trailing_zeros() as usize;
                    word &= word - 1;
                    Some((index * 64 + bit) * FIELD_BYTES)
                })
            })
    }

    pub fn union(&mut self, other: Self) -> bool {
        let mut changed = false;
        for (a, b) in self.0.iter_mut().zip(other.0) {
            let merged = *a | b;
            changed |= merged != *a;
            *a = merged;
        }
        changed
    }

    pub fn intersection(self, other: Self) -> Self {
        Self(std::array::from_fn(|i| self.0[i] & other.0[i]))
    }

    pub fn difference(self, other: Self) -> Self {
        Self(std::array::from_fn(|i| self.0[i] & !other.0[i]))
    }
}

impl Extend<usize> for CpuFields {
    fn extend<T: IntoIterator<Item = usize>>(&mut self, items: T) {
        for off in items {
            self.insert(off);
        }
    }
}

impl FromIterator<usize> for CpuFields {
    fn from_iter<T: IntoIterator<Item = usize>>(items: T) -> Self {
        let mut result = Self::default();
        result.extend(items);
        result
    }
}

/// One transfer per original instruction, independent of how often a
/// loop grows its input. out = (in - kill) | writes.
struct Transfer {
    kill: CpuFields,
    writes: CpuFields,
    successors: [Option<usize>; 2],
}

impl Transfer {
    fn new(insn: &Insn, leaves: &BTreeMap<u64, LeafCall>, successors: [Option<usize>; 2]) -> Self {
        let mut kill = CpuFields::default();
        let mut writes = CpuFields::default();
        for stmt in &insn.stmts {
            writes.extend(written_fields(stmt));
            match stmt {
                Stmt::Call(target) if leaves.contains_key(target) => {
                    let observed = leaves[target].fields.used;
                    kill.union(observed);
                    writes = writes.difference(observed);
                }
                Stmt::Call(_)
                | Stmt::CallIndirect(_)
                | Stmt::Svc(_)
                | Stmt::CpuOp(_)
                | Stmt::Service { .. } => {
                    // The original complete boundary returns current
                    // memory for every used register.
                    kill = CpuFields([u64::MAX; WORDS]);
                    writes.clear();
                }
                _ => {}
            }
        }
        Self {
            kill,
            writes,
            successors,
        }
    }

    fn output(&self, incoming: CpuFields) -> CpuFields {
        let mut result = incoming.difference(self.kill);
        result.union(self.writes);
        result
    }
}

pub(super) fn incoming(
    insns: &BTreeMap<u64, Insn>,
    leaves: &BTreeMap<u64, LeafCall>,
    procedure: Option<&Procedure>,
) -> BTreeMap<u64, CpuFields> {
    let mut ordinals: BTreeMap<_, _> = insns
        .keys()
        .enumerate()
        .map(|(index, &pc)| (pc, index))
        .collect();
    // External continuations share a merged state at their actual exit
    // edge. They have no transfer of their own inside this entry.
    let mut total = ordinals.len();
    let transfers: Vec<_> = insns
        .values()
        .map(|insn| {
            let successors = writeback_targets(insn).map(|pc| {
                pc.map(|pc| {
                    *ordinals.entry(pc).or_insert_with(|| {
                        let index = total;
                        total += 1;
                        index
                    })
                })
            });
            Transfer::new(insn, leaves, successors)
        })
        .collect();
    let mut states = vec![CpuFields::default(); total];
    let indirect: BTreeMap<_, Vec<_>> = procedure
        .into_iter()
        .flat_map(|owner| {
            insns
                .keys()
                .map(move |&pc| (pc, owner.indirect_candidates(pc)))
        })
        .filter(|(_, targets)| !targets.is_empty())
        .map(|(pc, targets)| {
            (
                ordinals[&pc],
                targets.iter().map(|target| ordinals[target]).collect(),
            )
        })
        .collect();
    let mut pending: VecDeque<_> = (0..transfers.len()).collect();
    let mut queued = vec![true; transfers.len()];
    while let Some(i) = pending.pop_front() {
        queued[i] = false;
        let transfer = &transfers[i];
        let out = transfer.output(states[i]);
        let local = indirect.get(&i).into_iter().flatten().copied();
        for target in transfer.successors.into_iter().flatten().chain(local) {
            if states[target].union(out) && target < transfers.len() && !queued[target] {
                queued[target] = true;
                pending.push_back(target);
            }
        }
    }
    ordinals
        .into_iter()
        .map(|(pc, index)| (pc, states[index]))
        .collect()
}

fn writeback_targets(insn: &Insn) -> [Option<u64>; 2] {
    match insn.control() {
        Control::Jump(target) => [Some(target), None],
        Control::JumpIf(target) => [Some(target), Some(insn.next())],
        Control::Fallthrough | Control::Call(_) | Control::CallIndirect => {
            [Some(insn.next()), None]
        }
        _ => [None, None],
    }
}
