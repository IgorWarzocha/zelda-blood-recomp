//! Aggregate native plan work; no resource walks or hashes on a warm hit.
use std::sync::atomic::{AtomicU64, Ordering};
static REQUESTS: AtomicU64 = AtomicU64::new(0);
static PLANNED: AtomicU64 = AtomicU64::new(0);
static LOCAL_HITS: AtomicU64 = AtomicU64::new(0);
static LOCAL_BUILDS: AtomicU64 = AtomicU64::new(0);
static LOCAL_REHYDRATES: AtomicU64 = AtomicU64::new(0);
static LOCAL_ROLE_LENDS: AtomicU64 = AtomicU64::new(0);
static LOCAL_BINDING_LENDS: AtomicU64 = AtomicU64::new(0);
static INPUT_EFFECTS: AtomicU64 = AtomicU64::new(0);
static INPUT_OPERANDS: AtomicU64 = AtomicU64::new(0);
static INPUT_RANGES: AtomicU64 = AtomicU64::new(0);
static WATCH_REQUESTS: AtomicU64 = AtomicU64::new(0);
static WATCH_OWNERS: AtomicU64 = AtomicU64::new(0);
static BINDING_HITS: AtomicU64 = AtomicU64::new(0);
static BINDING_BUILDS: AtomicU64 = AtomicU64::new(0);
static BINDING_SCHEMA_LENDS: AtomicU64 = AtomicU64::new(0);
static BINDING_MISSES: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// Furthest exact prefix among this plan's retained candidates. This does not
/// infer whether an evicted or never-seen product would still be eligible.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum BindingMiss {
    Empty,
    Schema,
    Targets,
    Layout,
    Rows,
}

static DEFERRED: AtomicU64 = AtomicU64::new(0);
static EVICTED: AtomicU64 = AtomicU64::new(0);
static UNRETAINED: AtomicU64 = AtomicU64::new(0);
static RETIRED: AtomicU64 = AtomicU64::new(0);
static RACES: AtomicU64 = AtomicU64::new(0);
static AFTER_EVICTION: AtomicU64 = AtomicU64::new(0);
static ACROSS_SITES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static DECLINES: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
static EVICTIONS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

pub(super) fn request(planned: bool) {
    PLANNED.fetch_add(u64::from(planned), Ordering::Relaxed);
    let requests = REQUESTS.fetch_add(1, Ordering::Relaxed) + 1;
    if requests % 1024 == 0 && platform::frame_trace::event_enabled("nvn_launch_plan") {
        let get = |n: &AtomicU64| n.load(Ordering::Relaxed);
        let (entries, host, heap, backing) = super::retention::totals();
        platform::frame_trace::event(
            "nvn_launch_plan",
            format_args!(
                "requests={requests} planned={} local_hits={} local_builds={} local_rehydrates={} local_role_lends={} local_binding_lends={} input_effects={} input_operands={} input_ranges={} watch_requests={} watch_owners={} binding_hits={} binding_builds={} binding_schema_lends={} binding_miss_empty={} binding_miss_schema={} binding_miss_targets={} binding_miss_layout={} binding_miss_rows={} deferred={} evicted={} unretained={} entries={entries} host_bytes={host} heap_bytes={heap} backing_bytes={backing} cross_site_local={} cross_site_binding={} repeat_evicted_key={} revoked={} publish_races={} decline_collision={} decline_oversize={} decline_retired={} decline_backing={} evict_entries={} evict_host={} evict_heap={} evict_backing={}",
                get(&PLANNED),
                get(&LOCAL_HITS),
                get(&LOCAL_BUILDS),
                get(&LOCAL_REHYDRATES),
                get(&LOCAL_ROLE_LENDS),
                get(&LOCAL_BINDING_LENDS),
                get(&INPUT_EFFECTS),
                get(&INPUT_OPERANDS),
                get(&INPUT_RANGES),
                get(&WATCH_REQUESTS),
                get(&WATCH_OWNERS),
                get(&BINDING_HITS),
                get(&BINDING_BUILDS),
                get(&BINDING_SCHEMA_LENDS),
                get(&BINDING_MISSES[BindingMiss::Empty as usize]),
                get(&BINDING_MISSES[BindingMiss::Schema as usize]),
                get(&BINDING_MISSES[BindingMiss::Targets as usize]),
                get(&BINDING_MISSES[BindingMiss::Layout as usize]),
                get(&BINDING_MISSES[BindingMiss::Rows as usize]),
                get(&DEFERRED),
                get(&EVICTED),
                get(&UNRETAINED),
                get(&ACROSS_SITES[0]),
                get(&ACROSS_SITES[1]),
                get(&AFTER_EVICTION),
                get(&RETIRED),
                get(&RACES),
                get(&DECLINES[0]),
                get(&DECLINES[1]),
                get(&DECLINES[2]),
                get(&DECLINES[3]),
                get(&EVICTIONS[0]),
                get(&EVICTIONS[1]),
                get(&EVICTIONS[2]),
                get(&EVICTIONS[3]),
            ),
        );
    }
}
pub(super) fn local_hit(roles: bool, binding: bool) {
    LOCAL_HITS.fetch_add(1, Ordering::Relaxed);
    if roles {
        LOCAL_ROLE_LENDS.fetch_add(1, Ordering::Relaxed);
    }
    if binding {
        LOCAL_BINDING_LENDS.fetch_add(1, Ordering::Relaxed);
    }
}
pub(super) fn local_build() {
    LOCAL_BUILDS.fetch_add(1, Ordering::Relaxed);
}
pub(super) fn local_rehydrate() {
    LOCAL_REHYDRATES.fetch_add(1, Ordering::Relaxed);
}
pub(super) fn input_effects(operands: usize, ranges: usize) {
    INPUT_EFFECTS.fetch_add(1, Ordering::Relaxed);
    INPUT_OPERANDS.fetch_add(operands as u64, Ordering::Relaxed);
    INPUT_RANGES.fetch_add(ranges as u64, Ordering::Relaxed);
}
pub(super) fn watch_owners(requests: usize, owners: usize) {
    WATCH_REQUESTS.fetch_add(requests as u64, Ordering::Relaxed);
    WATCH_OWNERS.fetch_add(owners as u64, Ordering::Relaxed);
}
pub(super) fn binding_hit(schema: bool) {
    BINDING_HITS.fetch_add(1, Ordering::Relaxed);
    if schema {
        BINDING_SCHEMA_LENDS.fetch_add(1, Ordering::Relaxed);
    }
}
pub(super) fn binding_build(reason: BindingMiss) {
    BINDING_BUILDS.fetch_add(1, Ordering::Relaxed);
    BINDING_MISSES[reason as usize].fetch_add(1, Ordering::Relaxed);
}
pub(super) fn deferred() {
    DEFERRED.fetch_add(1, Ordering::Relaxed);
}
pub(super) fn evicted(reason: &str) {
    EVICTED.fetch_add(1, Ordering::Relaxed);
    EVICTIONS[match reason {
        "entries" => 0,
        "host" => 1,
        "heap" => 2,
        "backing" => 3,
        _ => unreachable!(),
    }]
    .fetch_add(1, Ordering::Relaxed);
}
pub(super) fn decline(reason: &str) {
    UNRETAINED.fetch_add(1, Ordering::Relaxed);
    DECLINES[match reason {
        "collision" => 0,
        "oversize" => 1,
        "retired" => 2,
        "backing" => 3,
        _ => unreachable!(),
    }]
    .fetch_add(1, Ordering::Relaxed);
}
pub(super) fn revoked() {
    RETIRED.fetch_add(1, Ordering::Relaxed);
}
pub(super) fn raced() {
    RACES.fetch_add(1, Ordering::Relaxed);
}
pub(super) fn repeat_eviction() {
    AFTER_EVICTION.fetch_add(1, Ordering::Relaxed);
}
pub(super) fn shared_site(binding: bool) {
    ACROSS_SITES[usize::from(binding)].fetch_add(1, Ordering::Relaxed);
}
