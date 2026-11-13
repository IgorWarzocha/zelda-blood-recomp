//! Reusable scalar facts, never pointer authority or allocation permissions.
use super::*;
use std::collections::{HashMap, HashSet, VecDeque};

const LIMIT: usize = 16384;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Key {
    pub source: [u8; 32],
    pub expression: usize,
    pub groups: Option<[u32; 3]>,
    pub local: [u32; 3],
}

#[derive(Clone)]
pub(super) struct Fact {
    // Retaining the node prevents identity reuse after source retirement.
    pub _expression: n::ScalarExpr,
    pub inputs: Vec<(u8, u32, Option<u32>)>,
    pub bounds: Option<(u32, u32)>,
}

#[derive(Default)]
pub(in crate::native::replay) struct Bounds {
    entries: HashMap<Key, Fact>,
    order: VecDeque<Key>,
    requests: u64,
    reused: u64,
    rejected: HashSet<([u8; 32], u32)>,
}

impl Bounds {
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

    pub(super) fn get(&self, key: &Key) -> Option<Fact> {
        self.entries.get(key).cloned()
    }

    pub(super) fn insert(&mut self, key: Key, fact: Fact) {
        if !self.entries.contains_key(&key) {
            if self.entries.len() == LIMIT {
                if let Some(old) = self.order.pop_front() {
                    self.entries.remove(&old);
                }
            }
            self.order.push_back(key);
        }
        self.entries.insert(key, fact);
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
                self.entries.len(),
            );
        }
    }
}
