//! Keep private Cpu fields in SSA until an actual observer or a mixed join.
use super::Procedure;
use super::a64::ir::{Insn, Stmt, SysReg};
use super::compare;
use super::control::{self, Continuations};
use super::register_effects::{read_fields, written_fields};
use std::collections::{BTreeMap, VecDeque};
use std::mem::offset_of;

const FIELD_BYTES: usize = 8;
const FIELD_WORDS: usize = size_of::<crate::cpu_abi::Cpu>().div_ceil(64 * FIELD_BYTES);

/// Offsets belong to the immutable Cpu ABI, not a per-entry catalogue.
/// Preserve ascending publication order and independent vector halves.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct CpuFields([u64; FIELD_WORDS]);

impl CpuFields {
    fn bit(off: usize) -> (usize, u64) {
        assert!(off.is_multiple_of(FIELD_BYTES) && off < size_of::<crate::cpu_abi::Cpu>());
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

    pub fn union(&mut self, other: Self) {
        for (a, b) in self.0.iter_mut().zip(other.0) {
            *a |= b;
        }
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

/// A cached field can serve reads; a dirty field additionally owes a store.
/// Both facts must hold on every incoming edge. When only some paths owe a
/// store we publish on those edges, not on the next call after the join.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct State {
    pub resident: CpuFields,
    pub dirty: CpuFields,
    pub comparison: Option<compare::Kind>,
}

pub(super) struct Access {
    pub load: CpuFields,
    pub dirty: CpuFields,
    pub boundary: bool,
}

impl State {
    pub fn advance(&mut self, stmt: &Stmt) -> Access {
        let reads = read_fields(stmt);
        let load = reads.difference(self.resident);
        self.dirty.extend(written_fields(stmt));
        self.resident.union(reads);
        self.resident.union(self.dirty);
        let dirty = self.dirty;
        let boundary = matches!(
            stmt,
            Stmt::Call(_)
                | Stmt::CallIndirect(_)
                | Stmt::Svc(_)
                | Stmt::CpuOp(_)
                | Stmt::Service { .. }
        );
        match stmt {
            Stmt::SetNzcv(expr) => self.comparison = compare::integer(expr),
            Stmt::FpCompare(plan) => {
                self.comparison = plan
                    .conditional
                    .is_none()
                    .then_some(compare::Kind::Float { wide: plan.wide });
            }
            // Replaying FCMP after DAZ changes would compare different operands.
            Stmt::SetSysReg(SysReg::Fpcr, _) => self.comparison = None,
            _ => {}
        }
        if boundary {
            // Even an admitted closed call can take the ordinary dispatch
            // arm. Its continuation starts with memory authoritative.
            *self = Self::default();
        }
        Access {
            load,
            dirty,
            boundary,
        }
    }

    fn meet(self, other: Self) -> Self {
        Self {
            resident: self.resident.intersection(other.resident),
            dirty: self.dirty.intersection(other.dirty),
            comparison: self
                .comparison
                .filter(|&kind| Some(kind) == other.comparison),
        }
    }
}

/// Compose the statement transfers once, outside the loop fixed point.
struct Transfer {
    reset: bool,
    generated: State,
    edges: std::ops::Range<usize>,
}

impl Transfer {
    fn output(&self, incoming: State) -> State {
        let mut result = self.generated;
        if !self.reset {
            if !result.dirty.contains(offset_of!(crate::cpu_abi::Cpu, nzcv))
                && !result.dirty.contains(offset_of!(crate::cpu_abi::Cpu, fpcr))
            {
                result.comparison = incoming.comparison;
            }
            result.resident.union(incoming.resident);
            result.dirty.union(incoming.dirty);
        }
        result
    }
}

pub(super) struct Plan {
    pub incoming: BTreeMap<u64, State>,
    pub publish: BTreeMap<(u64, u64), CpuFields>,
}

impl Plan {
    pub fn new(
        insns: &BTreeMap<u64, Insn>,
        continuations: &Continuations,
        procedure: Option<&Procedure>,
    ) -> Self {
        // External tails share a single exit block per destination. Include
        // those joins in the meet, but they have no transfer of their own.
        let mut pcs: Vec<_> = insns.keys().copied().collect();
        let mut ids: BTreeMap<_, _> = pcs.iter().enumerate().map(|(i, &pc)| (pc, i)).collect();
        let mut edges = Vec::new();
        let mut transfers = Vec::with_capacity(insns.len());
        for insn in insns.values() {
            let start = edges.len();
            let mut add = |target| {
                edges.push(*ids.entry(target).or_insert_with(|| {
                    pcs.push(target);
                    pcs.len() - 1
                }));
            };
            control::successors(insn, continuations).for_each(&mut add);
            if let Some(owner) = procedure {
                owner
                    .indirect_candidates(insn.addr)
                    .iter()
                    .copied()
                    .for_each(add);
            }
            let mut generated = State::default();
            let mut reset = false;
            for stmt in &insn.stmts {
                reset |= generated.advance(stmt).boundary;
            }
            transfers.push(Transfer {
                reset,
                generated,
                edges: start..edges.len(),
            });
        }

        // An unseen predecessor is not a clean predecessor. Seed only real
        // public entrances; arriving on a backedge can only remove facts.
        let mut states = vec![None; pcs.len()];
        let mut pending = VecDeque::new();
        let mut queued = vec![false; pcs.len()];
        for &entry in procedure.map_or(&pcs[..1], Procedure::entries) {
            let i = ids[&entry];
            states[i] = Some(State::default());
            pending.push_back(i);
            queued[i] = true;
        }
        while let Some(i) = pending.pop_front() {
            queued[i] = false;
            let transfer = &transfers[i];
            let out = transfer.output(states[i].unwrap());
            for &target in &edges[transfer.edges.clone()] {
                let next = states[target].map_or(out, |old| old.meet(out));
                if states[target] != Some(next) {
                    states[target] = Some(next);
                    if target < transfers.len() && !queued[target] {
                        pending.push_back(target);
                        queued[target] = true;
                    }
                }
            }
        }

        let mut publish = BTreeMap::new();
        for (i, transfer) in transfers.iter().enumerate() {
            let out = transfer.output(states[i].unwrap());
            for &target in &edges[transfer.edges.clone()] {
                let spill = out.dirty.difference(states[target].unwrap().dirty);
                if spill != CpuFields::default() {
                    publish.insert((pcs[i], pcs[target]), spill);
                }
            }
        }
        let incoming = ids
            .into_iter()
            .map(|(pc, i)| (pc, states[i].unwrap()))
            .collect();
        Self { incoming, publish }
    }
}
