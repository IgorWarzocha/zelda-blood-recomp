//! One device-wide working set, independent of recorder site and invocation
//! leases. Exact resource owners can remove just their cached variants.
use super::*;
use std::{
    collections::{BTreeSet, HashMap},
    sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed},
};

const SHARDS: usize = 8;
const HOST_BASE: usize = 64 << 20;
const HOST_FLOOR: u64 = 32 << 20;
const HOST_CEILING: u64 = 128 << 20;
const HOST_RESERVE: u64 = 4 << 30;
const HOST_TRIM_PER_SHARD: usize = 64;
const HEAP_LIMIT: u64 = (256 << 20) / SHARDS as u64;
const EVICTED_HISTORY: usize = 4096;
// Legacy descriptor sets still own targets. Native heap recipes never enter
// this ledger. Unique allocations are counted across all fallback shards.
const BACKING_LIMIT: u64 = 2 << 30;
const BACKING_RECLAIM_ENTRIES: usize = 32;

static HOST: AtomicU64 = AtomicU64::new(0);
static HEAP: AtomicU64 = AtomicU64::new(0);
static ENTRIES: AtomicU64 = AtomicU64::new(0);
static BACKING: AtomicU64 = AtomicU64::new(0);

pub(crate) struct Cache {
    shards: [Arc<Mutex<Shard>>; SHARDS],
    backing: Arc<Mutex<Backing>>,
    clock: AtomicU64,
    host_limit: AtomicUsize,
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            shards: Default::default(),
            backing: Default::default(),
            clock: AtomicU64::new(0),
            host_limit: AtomicUsize::new(HOST_BASE),
        }
    }
}

#[derive(Default)]
struct Shard {
    order: BTreeSet<(u64, u64)>,
    backing_order: BTreeSet<(u64, u64)>,
    evicted_keys: VecDeque<u64>,
    evicted_index: BTreeSet<u64>,
    rows: HashMap<u64, Entry>,
    host: usize,
    heap: u64,
}

struct Entry {
    value: Arc<Binding>,
    installed: u64,
    site: usize,
    use_clock: u64,
    host: usize,
    heap: u64,
    _backing: Option<BackingLease>,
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

#[derive(Clone, Copy)]
enum Pressure {
    Backing,
    Tables,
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
    fn victim(&self, pressure: Pressure) -> Option<(u64, u64)> {
        match pressure {
            Pressure::Backing => self.backing_order.first().copied(),
            Pressure::Tables => self.order.iter().copied().find(|&(_, key)| {
                matches!(
                    self.rows[&key].value.bound.as_deref(),
                    Some(Bound::Heap(heap)) if heap.snapshot.has_shared_products()
                )
            }),
        }
    }

    fn remove(&mut self, key: u64) -> Option<Entry> {
        let entry = self.rows.remove(&key)?;
        self.order.remove(&(entry.use_clock, key));
        if entry._backing.is_some() {
            self.backing_order.remove(&(entry.use_clock, key));
        }
        self.host -= entry.host;
        self.heap -= entry.heap;
        Some(entry)
    }

    fn evict(&mut self, key: u64, retired: &mut Vec<Entry>) {
        let mut entry = self.remove(key).unwrap();
        drop(entry._backing.take());
        retired.push(entry);
        if self.evicted_index.insert(key) {
            self.evicted_keys.push_back(key);
            if self.evicted_keys.len() > EVICTED_HISTORY {
                self.evicted_index
                    .remove(&self.evicted_keys.pop_front().unwrap());
            }
        }
    }
    fn touch(&mut self, key: u64, clock: u64) {
        // Cohorts at this granularity have no useful recency ordering amongst
        // themselves. Avoid churning two tree nodes for hot repeated uses.
        let entry = self.rows.get_mut(&key).unwrap();
        if clock - entry.use_clock < 64 {
            return;
        }
        self.order.remove(&(entry.use_clock, key));
        if entry._backing.is_some() {
            self.backing_order.remove(&(entry.use_clock, key));
            self.backing_order.insert((clock, key));
        }
        entry.use_clock = clock;
        self.order.insert((clock, key));
    }
}

impl Cache {
    /// Charge recipes, not a fixed count of wrappers. Use only a small
    /// fraction of shared host headroom after the existing emergency reserve.
    pub(crate) fn refresh_host_budget(&self, headroom: Option<u64>) {
        let limit = headroom.map_or(HOST_BASE, |free| {
            (free.saturating_sub(HOST_RESERVE) / 32).clamp(HOST_FLOOR, HOST_CEILING) as usize
        });
        self.host_limit.store(limit, Relaxed);
        let mut retired = Vec::new();
        for shard in &self.shards {
            let Ok(mut state) = shard.try_lock() else {
                continue;
            };
            for _ in 0..HOST_TRIM_PER_SHARD {
                if state.host <= limit / SHARDS {
                    break;
                }
                let &(_, victim) = state.order.first().unwrap();
                state.evict(victim, &mut retired);
                stats::evicted("host");
            }
        }
    }

    pub(super) fn host_limit(&self) -> usize {
        self.host_limit.load(Relaxed)
    }

    pub(super) fn binding(
        &self,
        key: u64,
        site: usize,
        Admission { packet, accesses }: Admission<'_>,
        lend: impl Fn(&Binding) -> bool,
        build: impl FnOnce() -> Result<Arc<Ready>, Error>,
    ) -> Result<Arc<Ready>, Error> {
        let shard = &self.shards[(key % SHARDS as u64) as usize];
        let mut state = shard
            .lock()
            .map_err(|_| Error::Invalid("launch working set poisoned"))?;
        if let Some((hit, origin)) = state
            .rows
            .get(&key)
            .filter(|entry| lend(&entry.value))
            .map(|entry| (entry.value.clone(), entry.site))
        {
            if site != origin {
                stats::shared_site();
            }
            state.touch(key, self.tick());
            drop(state);
            return hit.lend(accesses);
        }
        // Native allocation/descriptor work never holds the hash shard.
        drop(state);
        let result = build()?;
        let mut retired = Vec::new();
        let mut state = shard.lock().unwrap();
        if let Some((hit, origin)) = state
            .rows
            .get(&key)
            .filter(|entry| lend(&entry.value))
            .map(|entry| (entry.value.clone(), entry.site))
        {
            if site != origin {
                stats::shared_site();
            }
            state.touch(key, self.tick());
            stats::raced();
            drop(state);
            return hit.lend(accesses);
        }
        if let Some(entry) = state.rows.get(&key) {
            if !entry.value.expired_material() {
                stats::decline("collision");
                return Ok(result);
            }
            // A weak original wrapper is no longer qualified. A newly
            // admitted exact key may replace that inactive nomination.
            retired.extend(state.remove(key));
        }
        if state.evicted_index.contains(&key) {
            stats::repeat_eviction();
        }
        if result.product.bound.as_deref().is_some_and(
            |bound| matches!(bound, Bound::Heap(heap) if !heap.snapshot.optionally_retainable()),
        ) {
            // Execute the already built result. Return a cached table loan
            // rather than rebuilding or stranding the budget in dead recipes.
            if self.reclaim_one(key, &mut state, &mut retired, Pressure::Tables) {
                stats::evicted("product");
            }
            stats::decline("product");
            return Ok(result);
        }
        let host = result.product.bytes(packet);
        let heap = result
            .product
            .bound
            .as_ref()
            .map_or(0, |b| b.retained_heap_bytes());
        let host_limit = self.host_limit() / SHARDS;
        if host > host_limit || heap > HEAP_LIMIT {
            stats::decline("oversize");
            return Ok(result);
        }
        // A pressure shrink is retired in bounded maintenance cohorts, not
        // by the first required draw arriving at an over-limit shard.
        if state.host > host_limit {
            stats::decline("pressure");
            return Ok(result);
        }
        let mut watch = lifetime::Watch::default();
        for image in result.images.iter() {
            watch.image_identity(&image.surface);
        }
        let retains_backing = result.product.set_backing();
        for material in packet.materials.iter().flatten() {
            material.watch_launch_plan(&mut watch, retains_backing);
            if retains_backing {
                for surface in material.read_surfaces().chain(material.written_surfaces()) {
                    watch.image(surface);
                }
            }
        }
        // Include conservative bucket slack, recency nodes and the revoke
        // closure, not just the value stored in the shard's hash table.
        let word = std::mem::size_of::<usize>();
        let host = host
            + 2 * std::mem::size_of::<Entry>()
            + 12 * word
            + watch.len() * (6 * word + std::mem::size_of::<lifetime::Lease>());
        if host > host_limit {
            stats::decline("oversize");
            return Ok(result);
        }
        while state.host + host > host_limit || state.heap + heap > HEAP_LIMIT {
            let &(_, victim) = state.order.first().unwrap();
            let reason = if state.host + host > host_limit {
                "host"
            } else {
                "heap"
            };
            state.evict(victim, &mut retired);
            stats::evicted(reason);
        }
        let backing = if watch.footprints().next().is_some() {
            let Some(backing) = self.reclaim_backing(key, &mut state, &watch, &mut retired) else {
                stats::decline("backing");
                drop(state);
                drop(retired);
                return Ok(result);
            };
            Some(backing)
        } else {
            None
        };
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
        if backing.is_some() {
            state.backing_order.insert((use_clock, key));
        }
        state.rows.insert(
            key,
            Entry {
                value: result.product.clone(),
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
        key: u64,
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
            if !self.reclaim_one(key, local, retired, Pressure::Backing) {
                return None;
            }
            stats::evicted("backing");
        }
        self.acquire_backing(watch)
    }

    fn reclaim_one(
        &self,
        key: u64,
        local: &mut Shard,
        retired: &mut Vec<Entry>,
        pressure: Pressure,
    ) -> bool {
        let local_victim = local.victim(pressure);
        let mut oldest = local_victim.map_or(u64::MAX, |(clock, _)| clock);
        let mut peer = None;
        for (i, shard) in self.shards.iter().enumerate() {
            if i == (key % SHARDS as u64) as usize {
                continue;
            }
            // Admissions may hold different shards. Never wait on a peer
            // while retaining this one or the backing ledger.
            let Ok(other) = shard.try_lock() else {
                continue;
            };
            if let Some((clock, victim)) = other.victim(pressure)
                && clock < oldest
            {
                oldest = clock;
                peer = Some((other, victim));
            }
        }
        if let Some((mut owner, victim)) = peer {
            owner.evict(victim, retired);
        } else if let Some((_, victim)) = local_victim {
            local.evict(victim, retired);
        } else {
            return false;
        }
        true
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

pub(super) fn totals() -> (u64, u64, u64, u64) {
    (
        ENTRIES.load(Relaxed),
        HOST.load(Relaxed),
        HEAP.load(Relaxed),
        BACKING.load(Relaxed),
    )
}
