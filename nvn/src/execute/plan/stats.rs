//! Aggregate native plan work; no resource walks or hashes on a warm hit.
use std::sync::atomic::{AtomicU64, Ordering};
static REQUESTS: AtomicU64 = AtomicU64::new(0);
static PLANNED: AtomicU64 = AtomicU64::new(0);
static LOCAL_HITS: AtomicU64 = AtomicU64::new(0);
static LOCAL_BUILDS: AtomicU64 = AtomicU64::new(0);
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

pub(super) fn request(planned: bool) {
    PLANNED.fetch_add(u64::from(planned), Ordering::Relaxed);
    let requests = REQUESTS.fetch_add(1, Ordering::Relaxed) + 1;
    if requests % 1024 == 0 && platform::frame_trace::event_enabled("nvn_launch_plan") {
        let get = |n: &AtomicU64| n.load(Ordering::Relaxed);
        let (entries, host, heap) = super::retention::totals();
        platform::frame_trace::event(
            "nvn_launch_plan",
            format_args!(
                "requests={requests} planned={} local_hits={} local_builds={} local_role_lends={} local_binding_lends={} input_effects={} input_operands={} input_ranges={} watch_requests={} watch_owners={} binding_hits={} binding_builds={} binding_schema_lends={} binding_miss_empty={} binding_miss_schema={} binding_miss_targets={} binding_miss_layout={} binding_miss_rows={} deferred={} evicted={} unretained={} entries={entries} host_bytes={host} heap_bytes={heap}",
                get(&PLANNED),
                get(&LOCAL_HITS),
                get(&LOCAL_BUILDS),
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
pub(super) fn evicted() {
    EVICTED.fetch_add(1, Ordering::Relaxed);
}
pub(super) fn unretained() {
    UNRETAINED.fetch_add(1, Ordering::Relaxed);
}
