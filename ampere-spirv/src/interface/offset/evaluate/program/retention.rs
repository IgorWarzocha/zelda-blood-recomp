//! Retain only reached activation products. Continuations preserve the exact
//! predecessor's dense IDs; numeric inputs and evaluator budgets stay private.
use super::{Activation, Active, Owner, Program};
use std::{
    collections::{HashMap, VecDeque},
    fmt,
    mem::size_of,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

const PER_SOURCE_BYTES: usize = 256 * 1024;
const PER_SOURCE_STARTS: usize = 8;
const PER_SOURCE_CONTINUATIONS: usize = 8;
// Later-query products must never consume the first-root cache's allowance.
const START_BYTES: usize = 16 * 1024 * 1024;
const CONTINUATION_BYTES: usize = 32 * 1024 * 1024;
static LIVE_START_BYTES: AtomicUsize = AtomicUsize::new(0);
static LIVE_CONTINUATION_BYTES: AtomicUsize = AtomicUsize::new(0);
static START_EVICTIONS: AtomicU64 = AtomicU64::new(0);
static START_GLOBAL_REFUSED: AtomicU64 = AtomicU64::new(0);
static CONTINUATION_GLOBAL_REFUSED: AtomicU64 = AtomicU64::new(0);
static START_SOURCE_REFUSED: AtomicU64 = AtomicU64::new(0);
static CONTINUATION_SOURCE_REFUSED: AtomicU64 = AtomicU64::new(0);
static BUILDS: AtomicU64 = AtomicU64::new(0);
static HITS: AtomicU64 = AtomicU64::new(0);
static BUILT_NODES: AtomicU64 = AtomicU64::new(0);
static LENT_NODES: AtomicU64 = AtomicU64::new(0);
static REFUSED: AtomicU64 = AtomicU64::new(0);
static EXT_BUILDS: AtomicU64 = AtomicU64::new(0);
static EXT_HITS: AtomicU64 = AtomicU64::new(0);
static EXT_BUILT_NODES: AtomicU64 = AtomicU64::new(0);
static EXT_COPIED_NODES: AtomicU64 = AtomicU64::new(0);
static EXT_LENT_NODES: AtomicU64 = AtomicU64::new(0);
static EXT_LENT_PREFIX_NODES: AtomicU64 = AtomicU64::new(0);
static EXT_EVICTIONS: AtomicU64 = AtomicU64::new(0);
static EXT_REFUSED: AtomicU64 = AtomicU64::new(0);
static EXT_MAX_BYTES: AtomicUsize = AtomicUsize::new(0);
static PRIVATE_GROWTH: AtomicU64 = AtomicU64::new(0);
static PRIVATE_NODES: AtomicU64 = AtomicU64::new(0);

pub(super) struct Retained {
    pub(super) activation: Activation,
    // Issued by this original Program's cache and never reused, even after
    // eviction. No pointer, binding, queued word or numeric result is a key.
    id: u64,
    pub(super) root: usize,
    bytes: usize,
    continuation: bool,
}

impl Drop for Retained {
    fn drop(&mut self) {
        // Readers can outlive eviction; keep charging their actual allocation.
        let live = if self.continuation {
            &LIVE_CONTINUATION_BYTES
        } else {
            &LIVE_START_BYTES
        };
        live.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

struct Continuation {
    prefix: u64,
    root: usize,
    product: Arc<Retained>,
}

#[derive(Default)]
struct Cache {
    starts: VecDeque<(usize, Arc<Retained>)>,
    continuations: VecDeque<Continuation>,
    next_id: u64,
    bytes: usize,
}

impl Cache {
    fn get(&mut self, prefix: u64, root: usize) -> Option<Arc<Retained>> {
        if prefix == 0 {
            let at = self.starts.iter().position(|(id, _)| *id == root)?;
            let entry = self.starts.remove(at).unwrap();
            let value = entry.1.clone();
            self.starts.push_front(entry);
            Some(value)
        } else {
            let at = self
                .continuations
                .iter()
                .position(|e| e.prefix == prefix && e.root == root)?;
            let entry = self.continuations.remove(at).unwrap();
            let value = entry.product.clone();
            self.continuations.push_front(entry);
            Some(value)
        }
    }

    fn get_expression(&mut self, prefix: u64, identity: usize) -> Option<Arc<Retained>> {
        let matches = |product: &Retained| {
            product.activation.plan.nodes[product.root]
                .expression
                .runtime_identity()
                == identity
        };
        if prefix == 0 {
            let at = self
                .starts
                .iter()
                .position(|(_, product)| matches(product))?;
            let entry = self.starts.remove(at).unwrap();
            let value = entry.1.clone();
            self.starts.push_front(entry);
            Some(value)
        } else {
            let at = self
                .continuations
                .iter()
                .position(|entry| entry.prefix == prefix && matches(&entry.product))?;
            let entry = self.continuations.remove(at).unwrap();
            let value = entry.product.clone();
            self.continuations.push_front(entry);
            Some(value)
        }
    }

    fn drop_continuation(&mut self) -> bool {
        let Some(old) = self.continuations.pop_back() else {
            return false;
        };
        self.bytes -= old.product.bytes;
        EXT_EVICTIONS.fetch_add(1, Ordering::Relaxed);
        true
    }

    fn make_room(&mut self, prefix: u64, bytes: usize) -> bool {
        if prefix == 0 {
            while self.starts.len() >= PER_SOURCE_STARTS {
                self.bytes -= self.starts.pop_back().unwrap().1.bytes;
                START_EVICTIONS.fetch_add(1, Ordering::Relaxed);
            }
        } else {
            while self.continuations.len() >= PER_SOURCE_CONTINUATIONS {
                self.drop_continuation();
            }
        }
        while self.bytes + bytes > PER_SOURCE_BYTES {
            if self.drop_continuation() {
                continue;
            }
            // A later query cannot evict the first-root identities that make
            // its returning prefixes reachable. Preserve the original cache.
            if prefix != 0 {
                return false;
            }
            let Some((_, old)) = self.starts.pop_back() else {
                return false;
            };
            self.bytes -= old.bytes;
            START_EVICTIONS.fetch_add(1, Ordering::Relaxed);
        }
        true
    }
}

#[derive(Default)]
pub(super) struct Activations(Mutex<Cache>);

impl Activations {
    pub(super) fn lookup(&self, active: &Active, identity: usize) -> Option<Arc<Retained>> {
        let (prefix, before) = match active {
            Active::Retained(product) => (product.id, product.activation.plan.nodes.len()),
            Active::Private(value) if value.plan.nodes.is_empty() => (0, 0),
            Active::Private(_) => return None,
        };
        let hit = self.0.lock().unwrap().get_expression(prefix, identity)?;
        if prefix == 0 {
            HITS.fetch_add(1, Ordering::Relaxed);
            LENT_NODES.fetch_add(hit.activation.plan.nodes.len() as u64, Ordering::Relaxed);
        } else {
            EXT_HITS.fetch_add(1, Ordering::Relaxed);
            EXT_LENT_PREFIX_NODES.fetch_add(before as u64, Ordering::Relaxed);
            EXT_LENT_NODES.fetch_add(
                (hit.activation.plan.nodes.len() - before) as u64,
                Ordering::Relaxed,
            );
        }
        Some(hit)
    }

    pub(super) fn start(&self, source: &Program, root: usize) -> Active {
        if let Some(hit) = self.0.lock().unwrap().get(0, root) {
            HITS.fetch_add(1, Ordering::Relaxed);
            LENT_NODES.fetch_add(hit.activation.plan.nodes.len() as u64, Ordering::Relaxed);
            return Active::Retained(hit);
        }
        let mut activation = Activation::default();
        let local = Owner::activate(&mut activation.plan, source, &mut activation.mapping, root);
        prepare_dependencies(&mut activation, source, root, local);
        BUILDS.fetch_add(1, Ordering::Relaxed);
        BUILT_NODES.fetch_add(activation.plan.nodes.len() as u64, Ordering::Relaxed);
        self.install(0, root, activation)
    }

    pub(super) fn extend(&self, source: &Program, prefix: &Arc<Retained>, root: usize) -> Active {
        let before = prefix.activation.plan.nodes.len();
        if let Some(hit) = self.0.lock().unwrap().get(prefix.id, root) {
            EXT_HITS.fetch_add(1, Ordering::Relaxed);
            EXT_LENT_PREFIX_NODES.fetch_add(before as u64, Ordering::Relaxed);
            EXT_LENT_NODES.fetch_add(
                (hit.activation.plan.nodes.len() - before) as u64,
                Ordering::Relaxed,
            );
            return Active::Retained(hit);
        }
        // Clone and grow only once for this exact prefix/root pair. Reuse does
        // not activate an unqueried node or alter earlier local numeric IDs.
        let mut activation = prefix.activation.clone();
        let local = Owner::activate(&mut activation.plan, source, &mut activation.mapping, root);
        prepare_dependencies(&mut activation, source, root, local);
        EXT_BUILDS.fetch_add(1, Ordering::Relaxed);
        EXT_COPIED_NODES.fetch_add(before as u64, Ordering::Relaxed);
        EXT_BUILT_NODES.fetch_add(
            (activation.plan.nodes.len() - before) as u64,
            Ordering::Relaxed,
        );
        self.install(prefix.id, root, activation)
    }

    fn install(&self, prefix: u64, root: usize, activation: Activation) -> Active {
        let bytes = charge(&activation);
        let refused = if prefix == 0 {
            &REFUSED
        } else {
            EXT_MAX_BYTES.fetch_max(bytes, Ordering::Relaxed);
            &EXT_REFUSED
        };
        let (live, limit, global_refused, source_refused) = if prefix == 0 {
            (
                &LIVE_START_BYTES,
                START_BYTES,
                &START_GLOBAL_REFUSED,
                &START_SOURCE_REFUSED,
            )
        } else {
            (
                &LIVE_CONTINUATION_BYTES,
                CONTINUATION_BYTES,
                &CONTINUATION_GLOBAL_REFUSED,
                &CONTINUATION_SOURCE_REFUSED,
            )
        };
        if bytes > PER_SOURCE_BYTES {
            source_refused.fetch_add(1, Ordering::Relaxed);
            refused.fetch_add(1, Ordering::Relaxed);
            return Active::Private(activation);
        }
        let mut cache = self.0.lock().unwrap();
        // Another evaluator may have completed this immutable product meanwhile.
        if let Some(hit) = cache.get(prefix, root) {
            return Active::Retained(hit);
        }
        let Some(id) = cache.next_id.checked_add(1) else {
            refused.fetch_add(1, Ordering::Relaxed);
            return Active::Private(activation);
        };
        if !cache.make_room(prefix, bytes) {
            source_refused.fetch_add(1, Ordering::Relaxed);
            refused.fetch_add(1, Ordering::Relaxed);
            return Active::Private(activation);
        }
        if live
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                used.checked_add(bytes).filter(|&next| next <= limit)
            })
            .is_err()
        {
            global_refused.fetch_add(1, Ordering::Relaxed);
            refused.fetch_add(1, Ordering::Relaxed);
            return Active::Private(activation);
        }
        cache.next_id = id;
        let local = activation.mapping.nodes[&root];
        let product = Arc::new(Retained {
            activation,
            id,
            root: local,
            bytes,
            continuation: prefix != 0,
        });
        cache.bytes += bytes;
        if prefix == 0 {
            cache.starts.push_front((root, product.clone()));
        } else {
            cache.continuations.push_front(Continuation {
                prefix,
                root,
                product: product.clone(),
            });
        }
        Active::Retained(product)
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
        .map(|id| activation.mapping.words[id])
        .collect();
    record.variables = source.nodes[root]
        .variables
        .iter()
        .map(|id| activation.mapping.variables[id])
        .collect();
    record.words.sort_unstable();
    record.variables.sort_unstable();
    activation.dependencies.insert(at, local);
}

fn map_charge<K, V>(map: &HashMap<K, V>) -> usize {
    // Include spare buckets and control bytes conservatively.
    map.capacity()
        .saturating_mul(2 * (size_of::<K>() + size_of::<V>() + size_of::<usize>()))
}

fn charge(value: &Activation) -> usize {
    let plan = &value.plan;
    let mapping = &value.mapping;
    let dependencies = value
        .dependencies
        .iter()
        .map(|&root| {
            let record = &plan.nodes[root];
            (record.words.capacity() + record.variables.capacity()) * size_of::<usize>()
        })
        .sum::<usize>();
    size_of::<Retained>()
        + 2 * size_of::<usize>()
        + PER_SOURCE_STARTS * size_of::<(usize, Arc<Retained>)>()
        + PER_SOURCE_CONTINUATIONS * size_of::<Continuation>()
        + plan.nodes.capacity() * size_of::<super::Record>()
        + plan.words.capacity() * size_of::<(u8, u32)>()
        + plan.variables.capacity() * size_of::<super::Variable>()
        + mapping.sources.capacity() * size_of::<usize>()
        + value.dependencies.capacity() * size_of::<usize>()
        + dependencies
        + map_charge(&mapping.nodes)
        + map_charge(&mapping.words)
        + map_charge(&mapping.variables)
}

pub(super) fn private_growth(nodes: usize) {
    PRIVATE_GROWTH.fetch_add(1, Ordering::Relaxed);
    PRIVATE_NODES.fetch_add(nodes as u64, Ordering::Relaxed);
}

pub(super) fn totals() -> (u64, u64, u64, u64, u64, u64) {
    (
        BUILDS.load(Ordering::Relaxed),
        HITS.load(Ordering::Relaxed),
        BUILT_NODES.load(Ordering::Relaxed),
        LENT_NODES.load(Ordering::Relaxed),
        (LIVE_START_BYTES.load(Ordering::Relaxed) + LIVE_CONTINUATION_BYTES.load(Ordering::Relaxed))
            as u64,
        REFUSED.load(Ordering::Relaxed),
    )
}

pub(super) struct ContinuationTotals([u64; 11], [u64; 7]);
pub(super) fn continuation_totals() -> ContinuationTotals {
    ContinuationTotals(
        [
            EXT_BUILDS.load(Ordering::Relaxed),
            EXT_HITS.load(Ordering::Relaxed),
            EXT_BUILT_NODES.load(Ordering::Relaxed),
            EXT_COPIED_NODES.load(Ordering::Relaxed),
            EXT_LENT_NODES.load(Ordering::Relaxed),
            EXT_LENT_PREFIX_NODES.load(Ordering::Relaxed),
            EXT_EVICTIONS.load(Ordering::Relaxed),
            EXT_REFUSED.load(Ordering::Relaxed),
            EXT_MAX_BYTES.load(Ordering::Relaxed) as u64,
            PRIVATE_GROWTH.load(Ordering::Relaxed),
            PRIVATE_NODES.load(Ordering::Relaxed),
        ],
        [
            LIVE_START_BYTES.load(Ordering::Relaxed) as u64,
            LIVE_CONTINUATION_BYTES.load(Ordering::Relaxed) as u64,
            START_EVICTIONS.load(Ordering::Relaxed),
            START_GLOBAL_REFUSED.load(Ordering::Relaxed),
            CONTINUATION_GLOBAL_REFUSED.load(Ordering::Relaxed),
            START_SOURCE_REFUSED.load(Ordering::Relaxed),
            CONTINUATION_SOURCE_REFUSED.load(Ordering::Relaxed),
        ],
    )
}
impl fmt::Display for ContinuationTotals {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(
            [
                builds,
                hits,
                built,
                copied,
                lent,
                lent_prefix,
                evictions,
                refused,
                largest,
                private,
                private_nodes,
            ],
            [
                start_live,
                continuation_live,
                start_evictions,
                start_global_refused,
                continuation_global_refused,
                start_source_refused,
                continuation_source_refused,
            ],
        ) = self;
        write!(
            out,
            "scalar_continuation_builds={builds} scalar_continuation_hits={hits} scalar_continuation_built_nodes={built} scalar_continuation_copied_nodes={copied} scalar_continuation_lent_nodes={lent} scalar_continuation_lent_prefix_nodes={lent_prefix} scalar_continuation_evictions={evictions} scalar_continuation_refused={refused} scalar_continuation_max_bytes={largest} scalar_private_extensions={private} scalar_private_extension_nodes={private_nodes} scalar_start_retained_bytes={start_live} scalar_continuation_retained_bytes={continuation_live} scalar_start_limit_bytes={START_BYTES} scalar_continuation_limit_bytes={CONTINUATION_BYTES} scalar_start_evictions={start_evictions} scalar_start_global_refused={start_global_refused} scalar_continuation_global_refused={continuation_global_refused} scalar_start_source_refused={start_source_refused} scalar_continuation_source_refused={continuation_source_refused}"
        )
    }
}
