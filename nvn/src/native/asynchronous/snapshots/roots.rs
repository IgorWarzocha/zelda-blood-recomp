//! Immutable consumer membership, separate from fresh replay root proofs.
use super::*;
use crate::native::DeviceSession;
use crate::native::asynchronous::prepare::CapturedRoots;
use std::{collections::HashMap, ops::Range, sync::Arc};
mod operands;
mod selection;
use crate::native::replay::native_shader::{PreparedGlobals, PreparedMixedGlobals};
pub(in crate::native) use operands::{NativeRootFallback, cpu_owned_root_bank};
use selection::Membership;
pub(in crate::native) use selection::{NativeRootSelection, NativeRootSnapshot};

type Consumer = (u64, usize, usize);

#[derive(Default)]
pub(super) struct Roots {
    entries: Arc<Vec<NativeRoot>>,
    consumers: HashMap<Consumer, Arc<Membership>>,
    retained_bytes: usize,
    deferred_targets: bool,
}

impl Roots {
    fn new(runtime: &DeviceSession, captured: CapturedRoots, failures: &StorageFailures) -> Self {
        // A captured leaf can be redirected by an earlier GPU operation.
        // Its recipe still needs the original generation of the new object.
        let (entries, deferred_targets, mut inputs) = captured.into_packet_parts();
        let mut consumers: HashMap<Consumer, Vec<Range<usize>>> = HashMap::new();
        let key = |root: &NativeRoot| (root.program, root.stage, root.cursor);
        let mut start = 0;
        while let Some(root) = entries.get(start) {
            let consumer = key(root);
            let end = start
                + 1
                + entries[start + 1..]
                    .iter()
                    .take_while(|root| key(root) == consumer)
                    .count();
            // Runs are appended in capture order. Repeated or noncontiguous
            // consumers keep every prefix, leaf, unresolved root and receipt.
            consumers.entry(consumer).or_default().push(start..end);
            start = end;
        }
        // An unresolved source may have no captured roots at all. It still
        // has a consumer-owned set of declared fallback alternatives.
        for &consumer in inputs.keys() {
            consumers.entry(consumer).or_default();
        }
        let consumers: HashMap<_, Arc<Membership>> = consumers
            .into_iter()
            .map(|(consumer, ranges)| {
                let mut membership = Membership::new(&entries, ranges);
                if let Some(input) = inputs.remove(&consumer) {
                    membership.prepare(
                        runtime,
                        &entries,
                        input.source,
                        &input.analysis,
                        input.bounds,
                        failures,
                    );
                }
                (consumer, Arc::new(membership))
            })
            .collect();
        let retained_bytes = entries.capacity() * std::mem::size_of::<NativeRoot>()
            + consumers.capacity() * std::mem::size_of::<(Consumer, Arc<Membership>)>()
            + consumers
                .values()
                .map(|membership| membership.retained_bytes())
                .sum::<usize>();
        Self {
            entries: Arc::new(entries),
            consumers,
            retained_bytes,
            deferred_targets,
        }
    }

    fn select(&self, program: u64, stage: usize, cursor: Option<usize>) -> NativeRootSelection {
        let membership = if let Some(cursor) = cursor {
            self.consumers
                .get(&(program, stage, cursor))
                .cloned()
                .unwrap_or_default()
        } else {
            // Explicit whole-stage diagnostics preserve original capture order.
            let mut ranges: Vec<Range<usize>> = Vec::new();
            for (at, root) in self.entries.iter().enumerate() {
                if root.program != program || root.stage != stage {
                    continue;
                }
                if let Some(last) = ranges.last_mut()
                    && last.end == at
                {
                    last.end += 1;
                } else {
                    ranges.push(at..at + 1);
                }
            }
            Arc::new(Membership::new(&self.entries, ranges))
        };
        NativeRootSelection::new(self.entries.clone(), membership)
    }

    pub(super) fn retained_len(&self) -> usize {
        self.retained_bytes
    }

    pub(super) fn has_deferred_targets(&self) -> bool {
        self.deferred_targets
    }
}

impl Packet {
    pub(in crate::native::asynchronous) fn set_native_roots(
        &mut self,
        runtime: &DeviceSession,
        roots: CapturedRoots,
    ) {
        self.native_roots = Roots::new(runtime, roots, &self.missing_storage);
    }
}

#[derive(Clone)]
pub(in crate::native) struct NativeRoot {
    pub program: u64,
    pub stage: usize,
    pub cursor: usize,
    pub groups: Option<[u32; 3]>,
    // Missing pointer authority retains this consumer's access class on the
    // declared alternatives; it is not permission to inspect later CPU bytes.
    pub range: Option<crate::native::replay::Range>,
    pub access: u32,
    pub captured_cpu: bool,
    pub declared: bool,
    pub ordered_gpu: bool,
    pub deferred: Option<shader::native::GlobalRoot>,
    pub proof: Option<NativeRootProof>,
    pub receipt: Option<root_receipt::Receipt>,
}

#[derive(Clone)]
pub(in crate::native) struct NativeRootProof {
    pub origin: shader::native::GlobalRoot,
    pub pointer: u64,
    pub leaf: bool,
    pub pool: crate::native::virtual_pool::PoolInfo,
}

impl NativeRoot {
    pub(in crate::native) fn unresolved(
        program: u64,
        stage: usize,
        cursor: usize,
        groups: Option<[u32; 3]>,
        access: u32,
    ) -> Self {
        Self {
            program,
            stage,
            cursor,
            groups,
            access,
            range: None,
            captured_cpu: false,
            declared: false,
            ordered_gpu: false,
            deferred: None,
            proof: None,
            receipt: None,
        }
    }
}

impl DeviceSession {
    pub(in crate::native) fn queued_native_roots(
        &self,
        program: u64,
        stage: usize,
    ) -> Result<Vec<NativeRoot>, Error> {
        self.queued_native_roots_at(program, stage, None)
    }

    pub(in crate::native) fn queued_native_roots_at(
        &self,
        program: u64,
        stage: usize,
        cursor: Option<usize>,
    ) -> Result<Vec<NativeRoot>, Error> {
        Ok(self
            .queued_native_root_snapshot(program, stage, cursor)?
            .map_or_else(Vec::new, |snapshot| snapshot.roots.materialise()))
    }

    pub(in crate::native) fn queued_native_root_snapshot(
        &self,
        program: u64,
        stage: usize,
        cursor: Option<usize>,
    ) -> Result<Option<NativeRootSnapshot>, Error> {
        let selected = {
            let visibility = self
                .shared
                .sync
                .visibility
                .lock()
                .map_err(|_| Error::Argument)?;
            visibility.active.as_ref().map(|packet| NativeRootSnapshot {
                roots: packet.native_roots.select(program, stage, cursor),
                failures: packet.missing_storage.clone(),
            })
        };
        // Root membership and unavailable witnesses are immutable packet
        // facts. Scalar values, mappings and resource admission remain live.
        Ok(selected)
    }
}
