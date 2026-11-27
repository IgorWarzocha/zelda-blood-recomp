//! Aggregate native plan work; no resource walks or hashes on a warm hit.
use std::sync::atomic::{AtomicU64, Ordering};
static REQUESTS: AtomicU64 = AtomicU64::new(0);
static PLANNED: AtomicU64 = AtomicU64::new(0);
static WATCH_REQUESTS: AtomicU64 = AtomicU64::new(0);
static WATCH_OWNERS: AtomicU64 = AtomicU64::new(0);
static BINDING_HITS: AtomicU64 = AtomicU64::new(0);
static BINDING_BUILDS: AtomicU64 = AtomicU64::new(0);
static BINDING_SCHEMA_LENDS: AtomicU64 = AtomicU64::new(0);
static BINDING_WRAPPER_RESTORES: AtomicU64 = AtomicU64::new(0);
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

impl BindingMiss {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Empty => "absent",
            Self::Schema => "schema",
            Self::Targets => "targets",
            Self::Layout => "layout",
            Self::Rows => "rows",
        }
    }
}

static DEFERRED: AtomicU64 = AtomicU64::new(0);
static EVICTED: AtomicU64 = AtomicU64::new(0);
static UNRETAINED: AtomicU64 = AtomicU64::new(0);
static RETIRED: AtomicU64 = AtomicU64::new(0);
static RACES: AtomicU64 = AtomicU64::new(0);
static AFTER_EVICTION: AtomicU64 = AtomicU64::new(0);
static ACROSS_SITES: AtomicU64 = AtomicU64::new(0);
static DECLINES: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
static EVICTIONS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

#[inline]
pub(super) fn configured() -> bool {
    platform::frame_trace::configured()
}

pub(super) fn request(planned: bool, pipeline: &super::Pipeline) {
    if !configured() {
        return;
    }
    PLANNED.fetch_add(u64::from(planned), Ordering::Relaxed);
    let requests = REQUESTS.fetch_add(1, Ordering::Relaxed) + 1;
    if requests % 1024 == 0 && platform::frame_trace::event_enabled("nvn_launch_plan") {
        let get = |n: &AtomicU64| n.load(Ordering::Relaxed);
        let (entries, host, heap, backing) = super::retention::totals();
        let host_limit = super::device_cache(pipeline).map_or(0, |cache| cache.host_limit());
        platform::frame_trace::event(
            "nvn_launch_plan",
            format_args!(
                "requests={requests} planned={} watch_requests={} watch_owners={} binding_hits={} binding_builds={} binding_schema_lends={} binding_wrapper_restores_in_capture={} binding_miss_empty={} binding_miss_schema={} binding_miss_targets={} binding_miss_layout={} binding_miss_rows={} deferred={} evicted={} unretained={} entries={entries} host_bytes={host} host_limit_bytes={host_limit} heap_bytes={heap} backing_bytes={backing} cross_site_binding={} repeat_evicted_key={} revoked={} publish_races={} decline_collision={} decline_oversize={} decline_retired={} decline_backing={} decline_product={} decline_pressure={} evict_host={} evict_heap={} evict_backing={} evict_product={}",
                get(&PLANNED),
                get(&WATCH_REQUESTS),
                get(&WATCH_OWNERS),
                get(&BINDING_HITS),
                get(&BINDING_BUILDS),
                get(&BINDING_SCHEMA_LENDS),
                get(&BINDING_WRAPPER_RESTORES),
                get(&BINDING_MISSES[BindingMiss::Empty as usize]),
                get(&BINDING_MISSES[BindingMiss::Schema as usize]),
                get(&BINDING_MISSES[BindingMiss::Targets as usize]),
                get(&BINDING_MISSES[BindingMiss::Layout as usize]),
                get(&BINDING_MISSES[BindingMiss::Rows as usize]),
                get(&DEFERRED),
                get(&EVICTED),
                get(&UNRETAINED),
                get(&ACROSS_SITES),
                get(&AFTER_EVICTION),
                get(&RETIRED),
                get(&RACES),
                get(&DECLINES[0]),
                get(&DECLINES[1]),
                get(&DECLINES[2]),
                get(&DECLINES[3]),
                get(&DECLINES[4]),
                get(&DECLINES[5]),
                get(&EVICTIONS[0]),
                get(&EVICTIONS[1]),
                get(&EVICTIONS[2]),
                get(&EVICTIONS[3]),
            ),
        );
    }
}
pub(super) fn watch_owners(requests: usize, owners: usize) {
    if !configured() {
        return;
    }
    WATCH_REQUESTS.fetch_add(requests as u64, Ordering::Relaxed);
    WATCH_OWNERS.fetch_add(owners as u64, Ordering::Relaxed);
}
pub(super) fn binding_hit(interface: &super::Interface, pipeline: &super::Pipeline) {
    if !configured() {
        return;
    }
    BINDING_HITS.fetch_add(1, Ordering::Relaxed);
    if interface.lends_schema(pipeline) {
        BINDING_SCHEMA_LENDS.fetch_add(1, Ordering::Relaxed);
    }
}
pub(super) fn binding_build(reason: BindingMiss) {
    if !configured() {
        return;
    }
    BINDING_BUILDS.fetch_add(1, Ordering::Relaxed);
    BINDING_MISSES[reason as usize].fetch_add(1, Ordering::Relaxed);
}
pub(super) fn wrapper_restore() {
    if platform::frame_trace::event_enabled("nvn_launch_plan") {
        BINDING_WRAPPER_RESTORES.fetch_add(1, Ordering::Relaxed);
    }
}
pub(super) fn deferred() {
    if configured() {
        DEFERRED.fetch_add(1, Ordering::Relaxed);
    }
}
pub(super) fn evicted(reason: &str) {
    if !configured() {
        return;
    }
    EVICTED.fetch_add(1, Ordering::Relaxed);
    EVICTIONS[match reason {
        "host" => 0,
        "heap" => 1,
        "backing" => 2,
        "product" => 3,
        _ => unreachable!(),
    }]
    .fetch_add(1, Ordering::Relaxed);
}
pub(super) fn decline(reason: &str) {
    if !configured() {
        return;
    }
    UNRETAINED.fetch_add(1, Ordering::Relaxed);
    DECLINES[match reason {
        "collision" => 0,
        "oversize" => 1,
        "retired" => 2,
        "backing" => 3,
        "product" => 4,
        "pressure" => 5,
        _ => unreachable!(),
    }]
    .fetch_add(1, Ordering::Relaxed);
}
pub(super) fn revoked() {
    if configured() {
        RETIRED.fetch_add(1, Ordering::Relaxed);
    }
}
pub(super) fn raced() {
    if configured() {
        RACES.fetch_add(1, Ordering::Relaxed);
    }
}
pub(super) fn repeat_eviction() {
    if configured() {
        AFTER_EVICTION.fetch_add(1, Ordering::Relaxed);
    }
}
pub(super) fn binding_origin(origin: Option<&super::WeakPlan>, site: &super::LaunchPlan) {
    if origin.is_some_and(|origin| !origin.matches(site)) {
        ACROSS_SITES.fetch_add(1, Ordering::Relaxed);
    }
}
