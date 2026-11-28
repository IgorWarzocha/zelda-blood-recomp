//! Reached activation paths share their original prefix and append only new
//! structural records. Numeric inputs, callbacks and work budgets stay private.
use super::{Activation, Active, Owner, Program};
use std::{
    collections::HashMap,
    mem::size_of,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicUsize, Ordering},
    },
};
mod cache;
mod stats;
use cache::{Cache, Continuation};
use stats::*;
pub(super) use stats::{continuation_totals, private_growth, totals};

const PER_SOURCE_BYTES: usize = 256 * 1024;
const PER_SOURCE_STARTS: usize = 8;
const PER_SOURCE_CONTINUATIONS: usize = 8;
const START_BYTES: usize = 16 * 1024 * 1024;
const CONTINUATION_BYTES: usize = 32 * 1024 * 1024;

pub(super) struct Retained {
    pub(super) activation: Box<Activation>,
    id: u64,
    source_root: usize,
    pub(super) root: usize,
    bytes: usize,
    continuation: bool,
    source_bytes: Arc<AtomicUsize>,
    // A live descendant owns this prefix, never the reverse. This nomination
    // can upgrade only a product still held by a cache path or an evaluator.
    next: Mutex<Option<Weak<Retained>>>,
}
impl Retained {
    fn expression(&self) -> usize {
        self.activation.plan.nodes[self.root]
            .expression
            .runtime_identity()
    }
    fn parent(&self) -> Option<&Arc<Self>> {
        self.activation.mapping.parent.as_ref()
    }
    fn successor(&self, identity: usize) -> Option<Arc<Self>> {
        let mut next = self.next.lock().unwrap();
        let Some(product) = next.as_ref().and_then(Weak::upgrade) else {
            *next = None;
            return None;
        };
        (product.parent().is_some_and(|p| p.id == self.id) && product.expression() == identity)
            .then_some(product)
    }
}
impl Drop for Retained {
    fn drop(&mut self) {
        let live = if self.continuation {
            &LIVE_CONTINUATION_BYTES
        } else {
            &LIVE_START_BYTES
        };
        live.fetch_sub(self.bytes, Ordering::Relaxed);
        self.source_bytes.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub(super) struct Activations {
    cache: Mutex<Cache>,
    bytes: Arc<AtomicUsize>,
}
impl Activations {
    pub(super) fn lookup(&self, active: &Active, identity: usize) -> Option<Arc<Retained>> {
        let prefix = match active {
            Active::Retained(product) => product.id,
            Active::Private(value) if value.plan.nodes.is_empty() => 0,
            Active::Private(_) => return None,
        };
        if let Active::Retained(product) = active
            && let Some(hit) = product.successor(identity)
        {
            return Some(hit);
        }
        let hit = self
            .cache
            .lock()
            .unwrap()
            .get_expression(prefix, identity)?;
        if let Active::Retained(parent) = active {
            *parent.next.lock().unwrap() = Some(Arc::downgrade(&hit));
        }
        Some(hit)
    }
    pub(super) fn start(&self, source: &Program, root: usize) -> Active {
        if let Some(hit) = self.cache.lock().unwrap().get(0, root) {
            return Active::Retained(hit);
        }
        let mut activation = Activation::default();
        let local = Owner::activate(&mut activation.plan, source, &mut activation.mapping, root);
        prepare_dependencies(&mut activation, source, root, local);
        self.install(0, root, activation)
    }
    pub(super) fn extend(&self, source: &Program, prefix: &Arc<Retained>, root: usize) -> Active {
        if let Some(hit) = self.cache.lock().unwrap().get(prefix.id, root) {
            return Active::Retained(hit);
        }
        // The parent remains the owner of earlier records and source mappings.
        // Each row array clones only its small chunk index, not its contents.
        let mut activation = Activation::from_prefix(prefix);
        let local = Owner::activate(&mut activation.plan, source, &mut activation.mapping, root);
        prepare_dependencies(&mut activation, source, root, local);
        self.install(prefix.id, root, activation)
    }
    fn install(&self, prefix: u64, root: usize, mut activation: Activation) -> Active {
        activation.seal();
        let bytes = charge(&activation);
        let (live, limit) = if prefix == 0 {
            (&LIVE_START_BYTES, START_BYTES)
        } else {
            (&LIVE_CONTINUATION_BYTES, CONTINUATION_BYTES)
        };
        if bytes > PER_SOURCE_BYTES {
            return Active::Private(activation);
        }
        let mut cache = self.cache.lock().unwrap();
        if let Some(hit) = cache.get(prefix, root) {
            return Active::Retained(hit);
        }
        if !cache.ensure_index(&self.bytes) {
            return Active::Private(activation);
        }
        let Some(id) = cache.next_id.checked_add(1) else {
            return Active::Private(activation);
        };
        if !cache.make_room(prefix, bytes, &self.bytes) {
            return Active::Private(activation);
        }
        if live
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.checked_add(bytes).filter(|&next| next <= limit)
            })
            .is_err()
        {
            return Active::Private(activation);
        }
        self.bytes.fetch_add(bytes, Ordering::Relaxed);
        cache.next_id = id;
        let local = activation.mapping.node(root).unwrap();
        let product = Arc::new(Retained {
            activation: Box::new(activation),
            id,
            source_root: root,
            root: local,
            bytes,
            continuation: prefix != 0,
            source_bytes: self.bytes.clone(),
            next: Mutex::default(),
        });
        if prefix == 0 {
            cache.starts.push_front((root, product.clone()));
        } else {
            *product.parent().unwrap().next.lock().unwrap() = Some(Arc::downgrade(&product));
            cache.continuations.push_front(Continuation {
                product: product.clone(),
            });
        }
        Active::Retained(product)
    }
    pub(super) fn completed(&self, product: &Arc<Retained>) {
        if product.continuation {
            self.cache.lock().unwrap().completed(product);
        }
    }
}
fn prepare_dependencies(activation: &mut Activation, source: &Program, root: usize, local: usize) {
    let Err(at) = activation.dependencies.binary_search(&local) else {
        return;
    };
    let record = &mut activation.plan.nodes[local];
    record.words = source.nodes[root]
        .words
        .iter()
        .map(|&id| activation.mapping.word(id).unwrap())
        .collect();
    record.variables = source.nodes[root]
        .variables
        .iter()
        .map(|&id| activation.mapping.variable(id).unwrap())
        .collect();
    record.words.sort_unstable();
    record.variables.sort_unstable();
    // A newly reached root follows every existing dense record. Existing roots
    // take the earlier mapping path and never require a new activation product.
    assert_eq!(at, activation.dependencies.len());
    activation.dependencies.push(local);
}

// Charge new immutable storage once. The retained parent keeps its own
// allocation charge while any descendant or evaluator still borrows it.
fn map<K, V>(map: &HashMap<K, V>) -> usize {
    map.capacity()
        .saturating_mul(2 * (size_of::<K>() + size_of::<V>() + size_of::<usize>()))
}
fn charge(value: &Activation) -> usize {
    let plan = &value.plan;
    let mapping = &value.mapping;
    let parent = mapping.parent.as_ref().map(|p| p.activation.as_ref());
    let nodes = parent.map_or(0, |p| p.plan.nodes.len());
    let words = parent.map_or(0, |p| p.plan.words.len());
    let variables = parent.map_or(0, |p| p.plan.variables.len());
    let sources = parent.map_or(0, |p| p.mapping.sources.len());
    let dependencies = parent.map_or(0, |p| p.dependencies.len());
    let records = (nodes..plan.nodes.len())
        .map(|i| {
            let record = &plan.nodes[i];
            (record.words.capacity() + record.variables.capacity()) * size_of::<usize>()
        })
        .sum::<usize>();
    // One weak successor may keep only a dead child's small control allocation.
    // Its boxed activation has already dropped; reserve that header once here.
    2 * (size_of::<Retained>() + 2 * size_of::<usize>())
        + size_of::<Activation>()
        + plan.nodes.own_bytes(nodes)
        + plan.words.own_bytes(words)
        + plan.variables.own_bytes(variables)
        + mapping.sources.own_bytes(sources)
        + value.dependencies.own_bytes(dependencies)
        + records
        + map(&mapping.nodes)
        + map(&mapping.words)
        + map(&mapping.variables)
}
