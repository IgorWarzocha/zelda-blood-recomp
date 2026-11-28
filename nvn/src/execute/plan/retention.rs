//! One device-wide working set, independent of recorder site and invocation
//! leases. Exact resource owners can remove just their cached variants.
use super::*;
mod admission;
mod history;
pub(super) use history::summary as history_summary;
use std::{
    collections::{BTreeSet, HashMap},
    hash::{BuildHasherDefault, Hasher},
    sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering::Relaxed},
};

#[derive(Default)]
struct Prehashed(u64);

impl Hasher for Prehashed {
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = self.0.wrapping_mul(0x517cc1b727220a95).wrapping_add(u64::from(b));
        }
    }
    fn write_u64(&mut self, i: u64) {
        self.0 = i;
    }
    fn write_usize(&mut self, i: usize) {
        self.0 = (i as u64).wrapping_mul(0x517cc1b727220a95);
    }
    fn finish(&self) -> u64 {
        self.0
    }
}

type FastMap<K, V> = HashMap<K, V, BuildHasherDefault<Prehashed>>;

const SHARDS: usize = 8;
const ALL_SHARDS: u8 = ((1u16 << SHARDS) - 1) as u8;
const _: () = assert!(SHARDS <= u8::BITS as usize);
const HOST_BASE: usize = 256 << 20;
const HOST_FLOOR: u64 = 32 << 20;
const HOST_CEILING: u64 = 512 << 20;
const HOST_RESERVE: u64 = 4 << 30;
const HOST_TRIM_PER_CUT: usize = 64;
const HEAP_LIMIT: u64 = (256 << 20) / SHARDS as u64;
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
    // The ordered device owner samples the target and services this debt.
    // Worker admissions only read host_limit and never increase the target.
    host_trim: AtomicU8,
    trim_cursor: AtomicU8,
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            shards: Default::default(),
            backing: Default::default(),
            clock: AtomicU64::new(0),
            host_limit: AtomicUsize::new(HOST_BASE),
            host_trim: AtomicU8::new(0),
            trim_cursor: AtomicU8::new(0),
        }
    }
}

#[derive(Default)]
struct Shard {
    order: BTreeSet<(u64, u64)>,
    backing_order: BTreeSet<(u64, u64)>,
    tables_order: BTreeSet<(u64, u64)>,
    history: Option<Box<history::History>>,
    rows: FastMap<u64, Entry>,
    host: usize,
    heap: u64,
}

enum WatchGuard {
    Flags(Box<[Arc<AtomicBool>]>),
    Legacy {
        _links: Vec<lifetime::Lease>,
        _revoke: Arc<dyn Fn() + Send + Sync>,
    },
}

impl WatchGuard {
    #[inline]
    fn is_live(&self) -> bool {
        match self {
            Self::Flags(flags) => flags
                .iter()
                .all(|flag| !flag.load(std::sync::atomic::Ordering::Acquire)),
            Self::Legacy { .. } => true,
        }
    }
}

struct Entry {
    value: Arc<Binding>,
    installed: u64,
    use_clock: u64,
    host: usize,
    heap: u64,
    has_shared_products: bool,
    _backing: Option<BackingLease>,
    watch: WatchGuard,
}

struct Detached {
    entry: Entry,
    reason: &'static str,
}

impl Drop for Detached {
    fn drop(&mut self) {
        provenance::removed(&self.entry.value, self.entry.installed, self.reason);
    }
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
                if stats::configured() {
                    BACKING.fetch_sub(bytes, Relaxed);
                }
            }
        }
    }
}

impl Drop for Entry {
    fn drop(&mut self) {
        if stats::configured() {
            HOST.fetch_sub(self.host as u64, Relaxed);
            HEAP.fetch_sub(self.heap, Relaxed);
            ENTRIES.fetch_sub(1, Relaxed);
        }
    }
}

impl Shard {
    fn victim(&self, pressure: Pressure) -> Option<(u64, u64)> {
        match pressure {
            Pressure::Backing => self.backing_order.first().copied(),
            Pressure::Tables => self.tables_order.first().copied(),
        }
    }

    fn remove(&mut self, key: u64, reason: &'static str) -> Option<Detached> {
        let entry = self.rows.remove(&key)?;
        self.order.remove(&(entry.use_clock, key));
        if entry._backing.is_some() {
            self.backing_order.remove(&(entry.use_clock, key));
        }
        if entry.has_shared_products {
            self.tables_order.remove(&(entry.use_clock, key));
        }
        self.host -= entry.host;
        self.heap -= entry.heap;
        Some(Detached { entry, reason })
    }

    fn evict(&mut self, key: u64, retired: &mut Vec<Detached>, reason: &'static str) {
        let mut detached = self.remove(key, reason).unwrap();
        if history::enabled() {
            self.history
                .get_or_insert_with(Default::default)
                .evicted(key, &detached.entry);
        }
        drop(detached.entry._backing.take());
        retired.push(detached);
        stats::evicted(reason);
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
        if entry.has_shared_products {
            self.tables_order.remove(&(entry.use_clock, key));
            self.tables_order.insert((clock, key));
        }
        entry.use_clock = clock;
        self.order.insert((clock, key));
    }
}

impl Cache {
    /// Charge recipes, not a fixed count of wrappers. Use only a small
    /// fraction of shared host headroom after the existing emergency reserve.
    pub(crate) fn refresh_host_budget(&self, sample: Option<platform::memory::MemoryPressure>) {
        let headroom = sample.map(|sample| sample.available_bytes);
        let limit = headroom.map_or(HOST_BASE, |free| {
            (free.saturating_sub(HOST_RESERVE) / 8).clamp(HOST_FLOOR, HOST_CEILING) as usize
        });
        let previous = self.host_limit.swap(limit, Relaxed);
        if previous > limit {
            self.host_trim.store(ALL_SHARDS, Relaxed);
        }
        if platform::frame_trace::event_enabled("nvn_launch_plan_budget") {
            let host = sample.map(|sample| sample.host_available_bytes);
            let cgroup_limit = sample.and_then(|sample| sample.cgroup_limit);
            let cgroup_charge = sample.and_then(|sample| sample.cgroup_charge);
            platform::frame_trace::event(
                "nvn_launch_plan_budget",
                format_args!(
                    "edge=target available_bytes={headroom:?} host_available_bytes={host:?} cgroup_limit_bytes={cgroup_limit:?} cgroup_charge_bytes={cgroup_charge:?} previous_bytes={previous} limit_bytes={limit} due={}",
                    self.host_trim.load(Relaxed)
                ),
            );
        }
    }

    pub(crate) fn trim_host_budget(&self) {
        let mut due = self.host_trim.load(Relaxed);
        if due == 0 {
            return;
        }
        use platform::frame_trace as trace;
        let event = "nvn_launch_plan_budget";
        let timing = trace::event_enabled(event).then(|| (trace::now_ns(), trace::thread_cpu_ns()));
        let limit = self.host_limit() / SHARDS;
        let start = self.trim_cursor.load(Relaxed) as usize;
        let mut retired = Vec::new();
        for i in (start..start + SHARDS).map(|i| i % SHARDS) {
            let bit = 1u8 << i;
            if due & bit == 0 {
                continue;
            }
            let Ok(mut state) = self.shards[i].try_lock() else {
                continue;
            };
            let before = state.host;
            for _ in 0..HOST_TRIM_PER_CUT {
                if state.host <= limit {
                    break;
                }
                let &(_, victim) = state.order.first().unwrap();
                state.evict(victim, &mut retired, "host");
            }
            let after = state.host;
            if after <= limit {
                due &= !bit;
            }
            drop(state);
            if !retired.is_empty() {
                self.trim_cursor.store(((i + 1) % SHARDS) as u8, Relaxed);
                let rows = retired.len();
                drop(retired);
                if let Some((begin_ns, cpu)) = timing {
                    let cpu_ns = cpu
                        .zip(trace::thread_cpu_ns())
                        .map(|(a, b)| b.saturating_sub(a));
                    trace::event(
                        event,
                        format_args!(
                            "edge=trim shard={i} before_bytes={before} after_bytes={after} limit_bytes={limit} rows={rows} due={due} begin_ns={begin_ns} end_ns={} cpu_ns={cpu_ns:?}",
                            trace::now_ns()
                        ),
                    );
                }
                break;
            }
        }
        self.host_trim.store(due, Relaxed);
    }

    pub(super) fn host_limit(&self) -> usize {
        self.host_limit.load(Relaxed)
    }

    fn tick(&self) -> u64 {
        self.clock.fetch_add(1, Relaxed) + 1
    }

    fn reclaim_backing(
        &self,
        key: u64,
        local: &mut Shard,
        watch: &mut lifetime::Watch<'_>,
        retired: &mut Vec<Detached>,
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
        }
        self.acquire_backing(watch)
    }

    fn reclaim_one(
        &self,
        key: u64,
        local: &mut Shard,
        retired: &mut Vec<Detached>,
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
        let reason = match pressure {
            Pressure::Backing => "backing",
            Pressure::Tables => "product",
        };
        if let Some((mut owner, victim)) = peer {
            owner.evict(victim, retired, reason);
        } else if let Some((_, victim)) = local_victim {
            local.evict(victim, retired, reason);
        } else {
            return false;
        }
        true
    }

    fn acquire_backing(&self, watch: &mut lifetime::Watch<'_>) -> Option<BackingLease> {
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
        if stats::configured() {
            BACKING.fetch_add(new, Relaxed);
        }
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
