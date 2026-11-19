//! Reusable scalar facts, never pointer authority or allocation permissions.
use super::*;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

const LIMIT: usize = 16384;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Exact,
    Enclosure,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Key {
    pub source: [u8; 32],
    pub groups: Option<[u32; 3]>,
    pub local: [u32; 3],
}

pub(super) struct Fact {
    // Retaining the node prevents identity reuse after source retirement.
    pub _expression: n::ScalarExpr,
    pub inputs: Vec<(u8, u32, Option<u32>)>,
    pub bounds: Option<(u32, u32)>,
}

struct Entry {
    kind: Kind,
    fact: Arc<Fact>,
    checked_operation: u64,
}

pub(super) enum Observation {
    Current(Option<(u32, u32)>),
    Retained(Arc<Fact>),
}

#[derive(Default)]
pub(in crate::native::replay) struct Bounds {
    active: Option<Key>,
    entries: HashMap<usize, Entry>,
    owners: HashMap<Key, HashMap<usize, Entry>>,
    order: VecDeque<(Key, usize)>,
    operation: u64,
    requests: u64,
    reused: u64,
    domain_work: n::ScalarDomainWork,
    program_work: n::ScalarProgramWork,
    rejected: HashSet<([u8; 32], u32)>,
}

impl Bounds {
    pub(super) fn record_program_work(&mut self, work: n::ScalarProgramWork) {
        let previous = self.program_work.roots;
        self.program_work.roots += work.roots;
        self.program_work.source_nodes += work.source_nodes;
        self.program_work.private_nodes += work.private_nodes;
        let work = &self.program_work;
        if work.roots != 0 && (previous == 0 || work.roots.ilog2() > previous.ilog2()) {
            eprintln!(
                "nvn.scalar_program roots={} source_nodes_activated={} private_nodes_compiled={}; source DAG/dependencies retained, queued word order and numeric evaluation remain operation-local",
                work.roots, work.source_nodes, work.private_nodes,
            );
        }
    }

    pub(super) fn begin(&mut self, key: Key) {
        // A new Words owner always invalidates the operation-local verdict.
        // Clear retained entries before the stamp could repeat.
        if let Some(next) = self.operation.checked_add(1) {
            self.operation = next;
        } else {
            self.active = None;
            self.entries.clear();
            self.owners.clear();
            self.order.clear();
            self.operation = 1;
        }
        if self.active == Some(key) {
            return;
        }
        let entries = self.owners.remove(&key).unwrap_or_default();
        let previous = std::mem::replace(&mut self.entries, entries);
        if let Some(old) = self.active.replace(key)
            && !previous.is_empty()
        {
            self.owners.insert(old, previous);
        }
    }

    pub(super) fn reject(
        &mut self,
        source: [u8; 32],
        proof: &crate::native::asynchronous::NativeRootProof,
        range: Range,
        offsets: n::OffsetRange,
        groups: Option<[u32; 3]>,
        cursor: Option<crate::native::replay::image_consumer::CommandKey>,
    ) {
        if self.rejected.len() >= 64 || !self.rejected.insert((source, proof.origin.access)) {
            return;
        }
        let source: String = source.iter().map(|byte| format!("{byte:02x}")).collect();
        eprintln!(
            "nvn.root_extent_rejected source={source} instruction={:#x} access={:#x} bank={} byte={} pointer={:#x} allocation_start={:#x} allocation_bytes={} offset_min={} offset_max={} width={} groups={groups:?} cursor={cursor:?}; exact first failed consumer per source/access, no executed-store claim",
            proof.origin.instruction,
            proof.origin.access,
            proof.origin.bank,
            proof.origin.byte,
            proof.pointer,
            range.address,
            range.size,
            offsets.min,
            offsets.max,
            proof.origin.extent.bytes,
        );
    }

    pub(super) fn get(&self, identity: usize, kind: Kind) -> Option<Observation> {
        let entry = self.entries.get(&identity)?;
        // Exact results can answer containment too. A loose enclosure never
        // supplies exact extrema or a singleton image handle. Both share the
        // existing bounded slot, with no second cache or retained expression.
        if kind == Kind::Exact && entry.kind == Kind::Enclosure {
            return None;
        }
        Some(if entry.checked_operation == self.operation {
            Observation::Current(entry.fact.bounds)
        } else {
            Observation::Retained(Arc::clone(&entry.fact))
        })
    }

    pub(super) fn checked(&mut self, identity: usize) {
        self.entries
            .get_mut(&identity)
            .expect("scalar fact retained through dependency validation")
            .checked_operation = self.operation;
    }

    fn evict(&mut self) {
        let Some((owner, identity)) = self.order.pop_front() else {
            return;
        };
        if self.active == Some(owner) {
            self.entries.remove(&identity);
        } else if let Some(entries) = self.owners.get_mut(&owner) {
            entries.remove(&identity);
            if entries.is_empty() {
                self.owners.remove(&owner);
            }
        }
    }

    pub(super) fn insert(&mut self, identity: usize, kind: Kind, fact: Fact) {
        if !self.entries.contains_key(&identity) {
            if self.order.len() == LIMIT {
                self.evict();
            }
            self.order.push_back((
                self.active.expect("scalar source selected by Words"),
                identity,
            ));
        }
        self.entries.insert(
            identity,
            Entry {
                kind,
                fact: Arc::new(fact),
                checked_operation: self.operation,
            },
        );
    }

    pub(super) fn record_domain_work(&mut self, work: n::ScalarDomainWork) {
        if work.attempts == 0 {
            return;
        }
        let previous = self.domain_work.attempts;
        self.domain_work.accumulate(work);
        let work = &self.domain_work;
        if previous == 0 || work.attempts.ilog2() > previous.ilog2() {
            eprintln!(
                "nvn.scalar_domain attempts={} completed={} budget_fallbacks={} unavailable={} points_started={} point_visits={} table_slots={} max_domain_points={}; bounded no-word proofs, cumulative extra scalar slots, no resource or completion grant",
                work.attempts,
                work.completed,
                work.budget_fallbacks,
                work.unavailable,
                work.points_started,
                work.point_visits,
                work.table_slots,
                work.max_domain_points,
            );
        }
    }

    pub(super) fn record(&mut self, reused: bool) {
        self.requests += 1;
        self.reused += u64::from(reused);
        if self.requests.is_power_of_two() && self.requests <= 65536 {
            eprintln!(
                "nvn.scalar_bounds requests={} reused={} evaluated={} retained={}; source/expression/geometry and exact queued scalar dependencies; pointers and allocation proofs remain fresh",
                self.requests,
                self.reused,
                self.requests - self.reused,
                self.order.len(),
            );
        }
    }
}
