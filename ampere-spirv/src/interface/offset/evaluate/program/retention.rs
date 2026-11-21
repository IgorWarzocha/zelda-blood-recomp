//! Retain the first reached DFS product, never a whole source activation or
//! numeric result. A later distinct root extends its exact prefix privately.
use super::{Activation, Active, Owner, Program};
use std::{
    collections::{HashMap, VecDeque},
    mem::size_of,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

const PER_SOURCE_BYTES: usize = 256 * 1024;
const PER_SOURCE_STARTS: usize = 8;
const RETAINED_BYTES: usize = 16 * 1024 * 1024;
static LIVE_BYTES: AtomicUsize = AtomicUsize::new(0);
static BUILDS: AtomicU64 = AtomicU64::new(0);
static HITS: AtomicU64 = AtomicU64::new(0);
static BUILT_NODES: AtomicU64 = AtomicU64::new(0);
static LENT_NODES: AtomicU64 = AtomicU64::new(0);
static REFUSED: AtomicU64 = AtomicU64::new(0);

pub(super) struct Retained {
    pub(super) activation: Activation,
    bytes: usize,
}

impl Drop for Retained {
    fn drop(&mut self) {
        // An evaluator can outlive eviction. Keep charging its actual retained
        // allocation until the final reader releases it.
        LIVE_BYTES.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

#[derive(Default)]
struct Cache {
    entries: VecDeque<(usize, Arc<Retained>)>,
    bytes: usize,
}

impl Cache {
    fn get(&mut self, root: usize) -> Option<Arc<Retained>> {
        let at = self.entries.iter().position(|(id, _)| *id == root)?;
        let entry = self.entries.remove(at).unwrap();
        let value = entry.1.clone();
        self.entries.push_front(entry);
        Some(value)
    }
}

#[derive(Default)]
pub(super) struct Starts(Mutex<Cache>);

impl Starts {
    pub(super) fn activate(&self, source: &Program, root: usize) -> Active {
        if let Some(hit) = self.0.lock().unwrap().get(root) {
            HITS.fetch_add(1, Ordering::Relaxed);
            LENT_NODES.fetch_add(hit.activation.plan.nodes.len() as u64, Ordering::Relaxed);
            return Active::Retained(hit);
        }
        let mut activation = Activation::default();
        let local = Owner::activate(&mut activation.plan, source, &mut activation.mapping, root);
        // Only the reached query owns translated dependency arrays. No unseen
        // node is activated and callback replay remains evaluator-private.
        let record = &mut activation.plan.nodes[local];
        record.words = source.nodes[root]
            .words
            .iter()
            .map(|id| activation.mapping.words[id])
            .collect();
        record.variables = source.nodes[root]
            .variables
            .iter()
            .map(|id| activation.mapping.variables[id])
            .collect();
        record.words.sort_unstable();
        record.variables.sort_unstable();
        activation.dependencies = Some(local);
        BUILDS.fetch_add(1, Ordering::Relaxed);
        BUILT_NODES.fetch_add(activation.plan.nodes.len() as u64, Ordering::Relaxed);
        let bytes = charge(&activation);
        if bytes > PER_SOURCE_BYTES {
            REFUSED.fetch_add(1, Ordering::Relaxed);
            return Active::Private(activation);
        }
        let mut cache = self.0.lock().unwrap();
        // Another evaluator may have completed the same first root meanwhile.
        if let Some(hit) = cache.get(root) {
            return Active::Retained(hit);
        }
        while cache.entries.len() >= PER_SOURCE_STARTS || cache.bytes + bytes > PER_SOURCE_BYTES {
            let (_, old) = cache
                .entries
                .pop_back()
                .expect("scalar first-root retention");
            cache.bytes -= old.bytes;
        }
        if LIVE_BYTES
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |live| {
                live.checked_add(bytes)
                    .filter(|&next| next <= RETAINED_BYTES)
            })
            .is_err()
        {
            REFUSED.fetch_add(1, Ordering::Relaxed);
            return Active::Private(activation);
        }
        let retained = Arc::new(Retained { activation, bytes });
        cache.bytes += bytes;
        cache.entries.push_front((root, retained.clone()));
        Active::Retained(retained)
    }
}

fn map_charge<K, V>(map: &HashMap<K, V>) -> usize {
    // HashMap capacity omits spare buckets and control bytes. Twice the
    // capacity, plus a word per bucket, bounds those native allocations.
    map.capacity()
        .saturating_mul(2 * (size_of::<K>() + size_of::<V>() + size_of::<usize>()))
}

fn charge(value: &Activation) -> usize {
    let plan = &value.plan;
    let mapping = &value.mapping;
    // Only the first queried root owns translated dependency arrays. Compiler
    // indices stay empty; expression allocations remain owned by Program.
    let dependencies = value.dependencies.map_or(0, |root| {
        let record = &plan.nodes[root];
        (record.words.capacity() + record.variables.capacity()) * size_of::<usize>()
    });
    size_of::<Retained>()
        + 2 * size_of::<usize>()
        + PER_SOURCE_STARTS * size_of::<(usize, Arc<Retained>)>()
        + plan.nodes.capacity() * size_of::<super::Record>()
        + plan.words.capacity() * size_of::<(u8, u32)>()
        + plan.variables.capacity() * size_of::<super::Variable>()
        + mapping.sources.capacity() * size_of::<usize>()
        + dependencies
        + map_charge(&mapping.nodes)
        + map_charge(&mapping.words)
        + map_charge(&mapping.variables)
}

pub(super) fn totals() -> (u64, u64, u64, u64, u64, u64) {
    (
        BUILDS.load(Ordering::Relaxed),
        HITS.load(Ordering::Relaxed),
        BUILT_NODES.load(Ordering::Relaxed),
        LENT_NODES.load(Ordering::Relaxed),
        LIVE_BYTES.load(Ordering::Relaxed) as u64,
        REFUSED.load(Ordering::Relaxed),
    )
}
