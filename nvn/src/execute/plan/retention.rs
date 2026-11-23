//! One device-wide working set, independent of recorder site and invocation
//! leases. Exact resource owners can remove just their cached variants.
use super::*;
use std::{
    collections::{BTreeSet, HashMap},
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};

const SHARDS: usize = 8;
const HOST_LIMIT: usize = (64 << 20) / SHARDS;
const HEAP_LIMIT: u64 = (256 << 20) / SHARDS as u64;
const ENTRY_LIMIT: usize = 32768 / SHARDS;
// A device-wide bound on distinct backing pinned by optional cache entries.
// Shared images and raw allocations only count once, including across shards.
const BACKING_LIMIT: u64 = 2 << 30;
const BACKING_RECLAIM_ENTRIES: usize = 32;

static HOST: AtomicU64 = AtomicU64::new(0);
static HEAP: AtomicU64 = AtomicU64::new(0);
static ENTRIES: AtomicU64 = AtomicU64::new(0);
static BACKING: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
pub(crate) struct Cache {
    shards: [Arc<Mutex<Shard>>; SHARDS],
    backing: Arc<Mutex<Backing>>,
    clock: AtomicU64,
}

#[derive(Default)]
struct Shard {
    order: BTreeSet<(u64, Key)>,
    evicted_keys: VecDeque<Key>,
    evicted_index: BTreeSet<Key>,
    rows: HashMap<Key, Entry>,
    host: usize,
    heap: u64,
}

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub(super) enum Key {
    Local(u64),
    Binding(u64),
}
impl Key {
    fn shard(self) -> usize {
        let (Self::Local(hash) | Self::Binding(hash)) = self;
        (hash % SHARDS as u64) as usize
    }
}

pub(super) enum Product {
    Local(Arc<Local>),
    Binding(Arc<Binding>),
}

struct Entry {
    value: Product,
    installed: u64,
    site: usize,
    use_clock: u64,
    host: usize,
    heap: u64,
    _backing: BackingLease,
    _links: Vec<lifetime::Lease>,
    _revoke: Arc<dyn Fn() + Send + Sync>,
}

#[derive(Default)]
struct Backing {
    bytes: u64,
    entries: HashMap<usize, (u64, usize)>,
}

struct BackingLease {
    owner: Arc<Mutex<Backing>>,
    keys: Box<[usize]>,
}

impl Drop for BackingLease {
    fn drop(&mut self) {
        let mut owner = self.owner.lock().unwrap();
        for key in self.keys.iter() {
            let (bytes, uses) = owner.entries.get_mut(key).unwrap();
            *uses -= 1;
            if *uses == 0 {
                let bytes = *bytes;
                owner.entries.remove(key);
                owner.bytes -= bytes;
                BACKING.fetch_sub(bytes, Relaxed);
            }
        }
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        HOST.fetch_sub(self.host as u64, Relaxed);
        HEAP.fetch_sub(self.heap, Relaxed);
        ENTRIES.fetch_sub(1, Relaxed);
    }
}

impl Shard {
    fn remove(&mut self, key: Key) -> Option<Entry> {
        let entry = self.rows.remove(&key)?;
        self.order.remove(&(entry.use_clock, key));
        self.host -= entry.host;
        self.heap -= entry.heap;
        Some(entry)
    }

    fn evict(&mut self, key: Key, retired: &mut Vec<Entry>) {
        let mut entry = self.remove(key).unwrap();
        entry._backing.release();
        retired.push(entry);
        if self.evicted_index.insert(key) {
            self.evicted_keys.push_back(key);
            if self.evicted_keys.len() > ENTRY_LIMIT {
                self.evicted_index
                    .remove(&self.evicted_keys.pop_front().unwrap());
            }
        }
    }
    fn touch(&mut self, key: Key, clock: u64) {
        // Cohorts at this granularity have no useful recency ordering amongst
        // themselves. Avoid churning two tree nodes for hot repeated uses.
        let entry = self.rows.get_mut(&key).unwrap();
        if clock - entry.use_clock < 64 {
            return;
        }
        self.order.remove(&(entry.use_clock, key));
        entry.use_clock = clock;
        self.order.insert((clock, key));
    }
}

impl Cache {
    pub(super) fn product<T>(
        &self,
        key: Key,
        site: usize,
        lend: impl Fn(&Product) -> Option<T>,
        build: impl FnOnce() -> Result<(T, Product), Error>,
    ) -> Result<T, Error> {
        let shard = &self.shards[key.shard()];
        let mut state = shard
            .lock()
            .map_err(|_| Error::Invalid("launch working set poisoned"))?;
        if let Some((hit, origin)) = state
            .rows
            .get(&key)
            .and_then(|entry| Some((lend(&entry.value)?, entry.site)))
        {
            if site != origin {
                stats::shared_site(matches!(key, Key::Binding(_)));
            }
            state.touch(key, self.tick());
            return Ok(hit);
        }
        // Native allocation/descriptor work never holds the hash shard.
        drop(state);
        let (result, product) = build()?;
        let mut state = shard.lock().unwrap();
        if let Some((hit, origin)) = state
            .rows
            .get(&key)
            .and_then(|entry| Some((lend(&entry.value)?, entry.site)))
        {
            if site != origin {
                stats::shared_site(matches!(key, Key::Binding(_)));
            }
            state.touch(key, self.tick());
            stats::raced();
            return Ok(hit);
        }
        if state.rows.contains_key(&key) {
            stats::decline("collision");
            return Ok(result);
        }
        if state.evicted_index.contains(&key) {
            stats::repeat_eviction();
        }
        let (host, heap) = product.bytes();
        if host > HOST_LIMIT || heap > HEAP_LIMIT {
            stats::decline("oversize");
            return Ok(result);
        }
        let installed = self.tick();
        let weak = Arc::downgrade(shard);
        let revoke: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            if let Some(shard) = weak.upgrade() {
                let entry = {
                    let mut shard = shard.lock().unwrap();
                    if shard
                        .rows
                        .get(&key)
                        .is_some_and(|entry| entry.installed == installed)
                    {
                        shard.remove(key)
                    } else {
                        None
                    }
                };
                if entry.is_some() {
                    stats::revoked();
                }
                drop(entry);
            }
        });
        let mut watch = lifetime::Watch::default();
        product.watch(&mut watch);
        let host = host
            + std::mem::size_of::<Entry>()
            + watch.len()
                * (std::mem::size_of::<usize>() * 2 + std::mem::size_of::<lifetime::Lease>());
        if host > HOST_LIMIT {
            stats::decline("oversize");
            return Ok(result);
        }
        let mut retired = Vec::new();
        while state.rows.len() >= ENTRY_LIMIT
            || state.host + host > HOST_LIMIT
            || state.heap + heap > HEAP_LIMIT
        {
            let &(_, victim) = state.order.first().unwrap();
            let reason = if state.rows.len() >= ENTRY_LIMIT {
                "entries"
            } else if state.host + host > HOST_LIMIT {
                "host"
            } else {
                "heap"
            };
            state.evict(victim, &mut retired);
            stats::evicted(reason);
        }
        let Some(backing) = self.reclaim_backing(key, &mut state, &watch, &mut retired) else {
            stats::decline("backing");
            drop(state);
            drop(retired);
            return Ok(result);
        };
        let Some(links) = watch.register(&revoke) else {
            stats::decline("retired");
            drop(state);
            drop(retired);
            return Ok(result);
        };
        let use_clock = self.tick();
        state.host += host;
        state.heap += heap;
        HOST.fetch_add(host as u64, Relaxed);
        HEAP.fetch_add(heap, Relaxed);
        ENTRIES.fetch_add(1, Relaxed);
        state.order.insert((use_clock, key));
        state.rows.insert(
            key,
            Entry {
                value: product,
                installed,
                site,
                use_clock,
                host,
                heap,
                _links: links,
                _backing: backing,
                _revoke: revoke,
            },
        );
        drop(state);
        drop(retired);
        Ok(result)
    }

    fn tick(&self) -> u64 {
        self.clock.fetch_add(1, Relaxed) + 1
    }

    fn reclaim_backing(
        &self,
        key: Key,
        local: &mut Shard,
        watch: &lifetime::Watch<'_>,
        retired: &mut Vec<Entry>,
    ) -> Option<BackingLease> {
        if watch.footprints().map(|(_, bytes)| bytes).sum::<u64>() > BACKING_LIMIT {
            return None;
        }
        for _ in 0..BACKING_RECLAIM_ENTRIES {
            if let Some(lease) = self.acquire_backing(watch) {
                return Some(lease);
            }
            let mut peer = None;
            let mut oldest = local.order.first().map_or(u64::MAX, |&(clock, _)| clock);
            for (i, shard) in self.shards.iter().enumerate() {
                if i == key.shard() {
                    continue;
                }
                // Admissions can hold distinct shards simultaneously. Never
                // wait for another shard or hold the backing ledger here.
                let Ok(other) = shard.try_lock() else {
                    continue;
                };
                let Some(&(clock, victim)) = other.order.first() else {
                    continue;
                };
                if clock < oldest {
                    oldest = clock;
                    peer = Some((other, victim));
                }
            }
            if let Some((mut owner, victim)) = peer {
                owner.evict(victim, retired);
            } else if let Some(&(_, victim)) = local.order.first() {
                local.evict(victim, retired);
            } else {
                return None;
            }
            stats::evicted("backing");
        }
        self.acquire_backing(watch)
    }

    fn acquire_backing(&self, watch: &lifetime::Watch<'_>) -> Option<BackingLease> {
        let mut backing = self.backing.lock().unwrap();
        let new: u64 = watch
            .footprints()
            .filter(|(key, _)| !backing.entries.contains_key(key))
            .map(|(_, bytes)| bytes)
            .sum();
        if backing.bytes.saturating_add(new) > BACKING_LIMIT {
            return None;
        }
        let keys = watch.footprints().map(|(key, _)| key).collect();
        for (key, bytes) in watch.footprints() {
            backing.entries.entry(key).or_insert((bytes, 0)).1 += 1;
        }
        backing.bytes += new;
        BACKING.fetch_add(new, Relaxed);
        Some(BackingLease {
            owner: self.backing.clone(),
            keys,
        })
    }
}

impl BackingLease {
    fn release(&mut self) {
        let keys = std::mem::take(&mut self.keys);
        drop(Self {
            owner: self.owner.clone(),
            keys,
        });
    }
}

impl Product {
    fn bytes(&self) -> (usize, u64) {
        match self {
            Self::Local(value) => (value.bytes(), 0),
            Self::Binding(value) => (
                value.bytes(),
                value.bound.as_ref().map_or(0, |b| b.retained_heap_bytes()),
            ),
        }
    }

    fn watch<'a>(&'a self, watch: &mut lifetime::Watch<'a>) {
        match self {
            Self::Local(value) => value.watch_into(watch),
            Self::Binding(value) => value.watch_into(watch),
        }
    }
}

pub(super) fn totals() -> (u64, u64, u64, u64) {
    (
        ENTRIES.load(Relaxed),
        HOST.load(Relaxed),
        HEAP.load(Relaxed),
        BACKING.load(Relaxed),
    )
}
