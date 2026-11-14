//! Immutable consumer membership, separate from fresh replay root proofs.
use super::*;
use std::{collections::HashMap, ops::Range, sync::Arc};

type Consumer = (u64, usize, usize);

#[derive(Default)]
pub(super) struct Roots {
    entries: Arc<Vec<NativeRoot>>,
    consumers: HashMap<Consumer, Vec<Range<usize>>>,
    retained_bytes: usize,
    deferred_targets: bool,
}

impl Roots {
    fn new(entries: Vec<NativeRoot>) -> Self {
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
        let retained_bytes = entries.capacity() * std::mem::size_of::<NativeRoot>()
            + consumers.capacity() * std::mem::size_of::<(Consumer, Vec<Range<usize>>)>()
            + consumers
                .values()
                .map(|ranges| ranges.capacity() * std::mem::size_of::<Range<usize>>())
                .sum::<usize>();
        // A captured leaf can be redirected by an earlier GPU operation.
        // Its recipe still needs the original generation of the new object.
        let deferred_targets = entries.iter().any(|root| root.deferred.is_some());
        Self {
            entries: Arc::new(entries),
            consumers,
            retained_bytes,
            deferred_targets,
        }
    }

    fn select(&self, program: u64, stage: usize, cursor: Option<usize>) -> Selection {
        Selection {
            entries: self.entries.clone(),
            consumer: cursor.map(|cursor| {
                self.consumers
                    .get(&(program, stage, cursor))
                    .cloned()
                    .unwrap_or_default()
            }),
            program,
            stage,
        }
    }

    pub(super) fn retained_len(&self) -> usize {
        self.retained_bytes
    }

    pub(super) fn has_deferred_targets(&self) -> bool {
        self.deferred_targets
    }
}

struct Selection {
    entries: Arc<Vec<NativeRoot>>,
    consumer: Option<Vec<Range<usize>>>,
    program: u64,
    stage: usize,
}

impl Selection {
    fn materialise(self) -> Vec<NativeRoot> {
        let Self {
            entries,
            consumer,
            program,
            stage,
        } = self;
        let Some(ranges) = consumer else {
            // Explicit whole-stage diagnostics retain their original order.
            return entries
                .iter()
                .filter(|root| root.program == program && root.stage == stage)
                .cloned()
                .collect();
        };
        let mut roots = Vec::with_capacity(ranges.iter().map(Range::len).sum());
        for range in ranges {
            roots.extend_from_slice(&entries[range]);
        }
        roots
    }
}

impl Packet {
    pub(in crate::native::asynchronous) fn set_native_roots(&mut self, roots: Vec<NativeRoot>) {
        self.native_roots = Roots::new(roots);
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

impl Runtime {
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
        let selected = {
            let visibility = self
                .asynchronous
                .visibility
                .lock()
                .map_err(|_| Error::Argument)?;
            visibility
                .active
                .as_ref()
                .map(|packet| packet.native_roots.select(program, stage, cursor))
        };
        // Mutable replay verdicts remain command-local. Materialise their copies
        // from retained immutable records after releasing the visibility mutex.
        Ok(selected.map_or_else(Vec::new, Selection::materialise))
    }
}
