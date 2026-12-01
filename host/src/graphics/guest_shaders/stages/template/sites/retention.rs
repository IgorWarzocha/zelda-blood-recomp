//! Shared optional ownership; ordinal-local current owners and native leases
//! are independent of cache admission, pressure and finalization.
use super::*;
use quick_cache::{DefaultHashBuilder, Lifecycle, Weighter, unsync};
use std::{
    fmt,
    sync::atomic::AtomicU64,
    time::{Duration, Instant},
};

const BASE_BYTES: u64 = 32 << 20;
const MAX_BYTES: u64 = 512 << 20;
// Leave the same emergency space as source/artifact and texture history.
// Stage metadata gets at most 1/16 of the remaining host/cgroup headroom.
const HOST_RESERVE: u64 = 4 << 30;
const HOT_PERCENT: u64 = 97;

struct Weight;
impl Weighter<u64, Variants> for Weight {
    fn weight(&self, _: &u64, variants: &Variants) -> u64 {
        variants.charge
    }
}

struct Retire;
struct Removed {
    id: u64,
    variants: Variants,
    hot: bool,
}

#[derive(Default)]
pub(in crate::graphics) struct Retired(Vec<Removed>);

impl Lifecycle<u64, Variants> for Retire {
    type RequestState = Retired;

    fn on_evict_cold(&self, retired: &mut Retired, id: u64, variants: Variants) {
        retired.0.push(Removed {
            id,
            variants,
            hot: false,
        });
    }

    fn on_evict_hot(&self, retired: &mut Retired, id: u64, variants: Variants) {
        retired.0.push(Removed {
            id,
            variants,
            hot: true,
        });
    }
}

type Cache = unsync::Cache<u64, Variants, Weight, DefaultHashBuilder, Retire>;

#[derive(Clone, Copy, Default)]
struct Trace {
    since_requests: u64,
    sampled_peak: u64,
    new_io: u64,
    new_source: u64,
    second_variant: u64,
    group_absent: u64,
    cold_evicted: u64,
    hot_evicted: u64,
    groups_evicted: u64,
    refused_groups: u64,
    refused_sites: u64,
    closed: u64,
}

pub(super) struct Store {
    cache: Cache,
    members: u64,
    group_index_bound: usize,
    next_headroom_check: Option<Instant>,
    available_bytes: Option<u64>,
    trace: Option<Trace>,
}

impl Store {
    fn account(&mut self, variants: &Variants, add: bool) {
        if add {
            self.members += variants.len;
            self.group_index_bound += variants.index_bound_bytes();
        } else {
            self.members -= variants.len;
            self.group_index_bound -= variants.index_bound_bytes();
        }
    }

    pub(super) fn get(&self, id: u64) -> Option<&Variants> {
        self.cache.get(&id)
    }

    pub(super) fn peek(&self, id: u64) -> Option<&Variants> {
        self.cache.peek(&id)
    }
}

pub(in crate::graphics::guest_shaders::stages::template) struct AlternateSites {
    next_ordinal: AtomicU64,
    pub(super) store: Mutex<Store>,
}

impl Default for AlternateSites {
    fn default() -> Self {
        let options = quick_cache::OptionsBuilder::new()
            .estimated_items_capacity(1024)
            .hot_allocation(HOT_PERCENT as f64 / 100.0)
            .weight_capacity(BASE_BYTES)
            .build()
            .unwrap();
        Self {
            next_ordinal: AtomicU64::new(0),
            store: Mutex::new(Store {
                cache: Cache::with_options(options, Weight, DefaultHashBuilder::default(), Retire),
                members: 0,
                group_index_bound: 0,
                next_headroom_check: None,
                available_bytes: None,
                trace: None,
            }),
        }
    }
}

impl AlternateSites {
    pub(super) fn ordinal(self: &Arc<Self>) -> Ordinal {
        Ordinal {
            id: self.next_ordinal.fetch_add(1, Relaxed),
            budget: self.clone(),
        }
    }

    pub(in crate::graphics::guest_shaders::stages::template) fn maintain(&self) {
        {
            let mut store = self.store.lock().unwrap();
            let cap = store.cache.capacity();
            if cap == MAX_BYTES || store.cache.weight() < cap * 3 / 4 {
                return;
            }
            let now = Instant::now();
            if store.next_headroom_check.is_some_and(|next| now < next) {
                return;
            }
            store.next_headroom_check = Some(now + Duration::from_secs(1));
        }
        // This existing stage maintenance cut owns neither the site nor the
        // cache lock while reading the kernel's actual host/cgroup headroom.
        let headroom = platform::memory::memory_headroom().map(|p| p.available_bytes);
        let supported =
            (headroom.unwrap_or(0).saturating_sub(HOST_RESERVE) / 16).clamp(BASE_BYTES, MAX_BYTES);
        let mut store = self.store.lock().unwrap();
        store.available_bytes = headroom;
        if supported > store.cache.capacity() {
            // Grow only: no rehash/walk or capacity-triggered destruction
            // under the cache lock. Further admission still has a hard bound.
            store.cache.set_capacity(supported);
        }
    }

    pub(in crate::graphics::guest_shaders::stages::template) fn snapshot(
        &self,
        previous_requests: u64,
    ) -> impl fmt::Display + use<> {
        let mut store = self.store.lock().unwrap();
        let charge = store.cache.weight();
        let trace = store.trace.get_or_insert_with(|| Trace {
            since_requests: previous_requests,
            ..Trace::default()
        });
        trace.sampled_peak = trace.sampled_peak.max(charge);
        Snapshot {
            trace: *trace,
            charge,
            groups: store.cache.len() as u64,
            members: store.members,
            index_bound: store.cache.memory_used().total() + store.group_index_bound,
            limit: store.cache.capacity(),
            available: store.available_bytes,
        }
    }
}

struct Snapshot {
    trace: Trace,
    charge: u64,
    groups: u64,
    members: u64,
    index_bound: usize,
    limit: u64,
    available: Option<u64>,
}

impl fmt::Display for Snapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let t = self.trace;
        write!(
            f,
            "alternate_groups={} alternate_optional_sites={} alternate_charged_bytes={} alternate_private_inline_bytes={} alternate_index_bound_bytes={} alternate_sampled_peak_bytes={} alternate_limit_bytes={} alternate_growth_headroom_known={} alternate_growth_headroom_bytes={} site_causes_since_requests={} site_build_new_io={} site_build_new_source={} site_build_second_variant={} site_build_group_absent={} site_cold_evicted={} site_hot_evicted={} site_evicted_groups={} site_refused_groups={} site_refused_optional={} site_closed_optional={}",
            self.groups,
            self.members - self.groups,
            self.charge,
            self.members * StageProcedure::INLINE_BYTES,
            self.index_bound,
            t.sampled_peak,
            self.limit,
            u8::from(self.available.is_some()),
            self.available.unwrap_or(0),
            t.since_requests,
            t.new_io,
            t.new_source,
            t.second_variant,
            t.group_absent,
            t.cold_evicted,
            t.hot_evicted,
            t.groups_evicted,
            t.refused_groups,
            t.refused_sites,
            t.closed,
        )
    }
}

pub(super) struct Ordinal {
    pub(super) budget: Arc<AlternateSites>,
    pub(super) id: u64,
}

impl Ordinal {
    pub(super) fn install(
        &self,
        had_ordinal: bool,
        previous: Arc<StageProcedure>,
        owner: Arc<StageProcedure>,
        retired: &mut Retired,
    ) -> u64 {
        let mut store = self.budget.store.lock().unwrap();
        let entry = store.cache.peek(&self.id);
        let bytes = owner.reservation();
        let capacity = store.cache.capacity();
        let fits = store.cache.weight() + bytes <= capacity
            && entry.is_some_and(|group| group.charge + bytes <= capacity * HOT_PERCENT / 100);
        if store.trace.is_some() {
            let has_source = entry.map(|group| {
                group
                    .sources
                    .contains_key(&(Arc::as_ptr(&owner.program.source) as usize))
            });
            let trace = store.trace.as_mut().unwrap();
            match has_source {
                Some(true) => trace.new_io += 1,
                Some(false) => trace.new_source += 1,
                None if had_ordinal => trace.group_absent += 1,
                None => trace.second_variant += 1,
            }
        }
        if fits {
            // The old current is already in this group. Append without
            // deleting its position or the other cohorts' eviction history.
            let mut group = store.cache.get_mut(&self.id).unwrap();
            let before = group.index_bound_bytes();
            group.remember(owner);
            let added_index = group.index_bound_bytes() - before;
            drop(group);
            store.group_index_bound += added_index;
            store.members += 1;
            return 0;
        }
        let mut group = if let Some((_, old)) = store.cache.remove_if(&self.id, |_| true) {
            store.account(&old, false);
            old
        } else {
            // Absent does not remove quick_cache's pressure ghost; retain
            // its recency hint when this original ordinal is readmitted.
            let mut group = Variants::default();
            group.remember(previous);
            group
        };
        group.remember(owner);
        store.account(&group, true);
        store.cache.insert_with_lifecycle(self.id, group, retired);
        let refused = store.trace.is_some() && !store.cache.contains_key(&self.id);
        let mut evicted = 0;
        for removed in &retired.0 {
            store.account(&removed.variants, false);
            let optional = removed.variants.len - 1;
            evicted += optional;
            if let Some(trace) = &mut store.trace {
                if refused && removed.id == self.id {
                    trace.refused_groups += 1;
                    trace.refused_sites += optional;
                } else {
                    trace.groups_evicted += 1;
                    if removed.hot {
                        trace.hot_evicted += optional;
                    } else {
                        trace.cold_evicted += optional;
                    }
                }
            }
        }
        evicted
    }
}

impl Drop for Ordinal {
    fn drop(&mut self) {
        let removed = {
            let mut store = self.budget.store.lock().unwrap();
            let removed = store.cache.remove(&self.id);
            if let Some((_, variants)) = &removed {
                store.account(variants, false);
                if let Some(trace) = &mut store.trace {
                    trace.closed += variants.len - 1;
                }
            }
            removed
        };
        drop(removed);
    }
}
