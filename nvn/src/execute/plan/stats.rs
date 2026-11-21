//! Aggregate native plan work; no resource walks or hashes on a warm hit.
use std::sync::atomic::{AtomicU64, Ordering};
static REQUESTS: AtomicU64 = AtomicU64::new(0);
static PLANNED: AtomicU64 = AtomicU64::new(0);
static LOCAL_HITS: AtomicU64 = AtomicU64::new(0);
static LOCAL_BUILDS: AtomicU64 = AtomicU64::new(0);
static INPUT_EFFECTS: AtomicU64 = AtomicU64::new(0);
static INPUT_OPERANDS: AtomicU64 = AtomicU64::new(0);
static INPUT_RANGES: AtomicU64 = AtomicU64::new(0);
static WATCH_REQUESTS: AtomicU64 = AtomicU64::new(0);
static WATCH_OWNERS: AtomicU64 = AtomicU64::new(0);
static BINDING_HITS: AtomicU64 = AtomicU64::new(0);
static BINDING_BUILDS: AtomicU64 = AtomicU64::new(0);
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
                "requests={requests} planned={} local_hits={} local_builds={} input_effects={} input_operands={} input_ranges={} watch_requests={} watch_owners={} binding_hits={} binding_builds={} deferred={} evicted={} unretained={} entries={entries} host_bytes={host} heap_bytes={heap}",
                get(&PLANNED),
                get(&LOCAL_HITS),
                get(&LOCAL_BUILDS),
                get(&INPUT_EFFECTS),
                get(&INPUT_OPERANDS),
                get(&INPUT_RANGES),
                get(&WATCH_REQUESTS),
                get(&WATCH_OWNERS),
                get(&BINDING_HITS),
                get(&BINDING_BUILDS),
                get(&DEFERRED),
                get(&EVICTED),
                get(&UNRETAINED),
            ),
        );
    }
}
pub(super) fn local_hit() {
    LOCAL_HITS.fetch_add(1, Ordering::Relaxed);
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
pub(super) fn binding_hit() {
    BINDING_HITS.fetch_add(1, Ordering::Relaxed);
}
pub(super) fn binding_build() {
    BINDING_BUILDS.fetch_add(1, Ordering::Relaxed);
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
