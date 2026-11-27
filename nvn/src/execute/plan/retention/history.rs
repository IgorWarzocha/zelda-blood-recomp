//! Capture-only key nomination census. A typed-equivalent binding must use
//! the same key. A key recurrence alone never proves typed equivalence.
use super::*;
use std::{fmt, sync::atomic::AtomicU64};

const WINDOW: usize = 4096;

#[derive(Default)]
pub(super) struct History {
    evicted: Keys,
    refused: Keys,
}

#[derive(Default)]
struct Keys {
    // Keep events, including repeated keys, in age order. An older occurrence
    // leaving the window must not hide a newer observed eviction or refusal.
    events: VecDeque<u64>,
    present: HashMap<u64, usize>,
}

impl Keys {
    fn push(&mut self, key: u64) -> bool {
        *self.present.entry(key).or_default() += 1;
        self.events.push_back(key);
        if self.events.len() <= WINDOW {
            return false;
        }
        let expired = self.events.pop_front().unwrap();
        let prior = self.present.get_mut(&expired).unwrap();
        *prior -= 1;
        if *prior == 0 {
            self.present.remove(&expired);
        }
        true
    }
}

static EVICT_REPEATS: AtomicU64 = AtomicU64::new(0);
static REFUSAL_REPEATS: AtomicU64 = AtomicU64::new(0);
static EVICT_TRUNCATED: AtomicU64 = AtomicU64::new(0);
static REFUSAL_TRUNCATED: AtomicU64 = AtomicU64::new(0);
static EVICTIONS: AtomicU64 = AtomicU64::new(0);
static EVICT_STALE: AtomicU64 = AtomicU64::new(0);
static EVICT_LIVE: AtomicU64 = AtomicU64::new(0);
static EVICT_SHARED_BOUND: AtomicU64 = AtomicU64::new(0);
static EVICT_LEGACY_BACKING: AtomicU64 = AtomicU64::new(0);
static REFUSALS: AtomicU64 = AtomicU64::new(0);

#[inline]
pub(super) fn enabled() -> bool {
    platform::frame_trace::event_enabled("nvn_launch_plan")
}

impl History {
    pub(super) fn evicted(&mut self, key: u64, entry: &Entry) {
        EVICTIONS.fetch_add(1, Relaxed);
        if self.evicted.push(key) {
            EVICT_TRUNCATED.fetch_add(1, Relaxed);
        }
        if entry.value.expired_material() {
            EVICT_STALE.fetch_add(1, Relaxed);
        }
        if Arc::strong_count(&entry.value) > 1 {
            EVICT_LIVE.fetch_add(1, Relaxed);
        }
        if entry
            .value
            .bound
            .as_ref()
            .is_some_and(|bound| Arc::strong_count(bound) > 1)
        {
            EVICT_SHARED_BOUND.fetch_add(1, Relaxed);
        }
        if entry._backing.is_some() {
            EVICT_LEGACY_BACKING.fetch_add(1, Relaxed);
        }
    }

    pub(super) fn refused(&mut self, key: u64) {
        REFUSALS.fetch_add(1, Relaxed);
        if self.refused.push(key) {
            REFUSAL_TRUNCATED.fetch_add(1, Relaxed);
        }
    }

    pub(super) fn before_build(&self, key: u64) {
        if self.evicted.present.contains_key(&key) {
            EVICT_REPEATS.fetch_add(1, Relaxed);
        }
        if self.refused.present.contains_key(&key) {
            REFUSAL_REPEATS.fetch_add(1, Relaxed);
        }
    }
}

pub(in crate::execute::plan) fn summary() -> impl fmt::Display {
    struct Summary;
    impl fmt::Display for Summary {
        fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
            let get = |stat: &AtomicU64| stat.load(Relaxed);
            write!(
                out,
                "repeat_evicted_key={} repeat_pressure_key={} evict_history_truncated={} pressure_history_truncated={} evict_capture={} evict_expired_material={} evict_live_binding={} evict_shared_bound={} evict_legacy_backing={} pressure_capture={} history_events_per_shard={WINDOW}",
                get(&EVICT_REPEATS),
                get(&REFUSAL_REPEATS),
                get(&EVICT_TRUNCATED),
                get(&REFUSAL_TRUNCATED),
                get(&EVICTIONS),
                get(&EVICT_STALE),
                get(&EVICT_LIVE),
                get(&EVICT_SHARED_BOUND),
                get(&EVICT_LEGACY_BACKING),
                get(&REFUSALS),
            )
        }
    }
    Summary
}
