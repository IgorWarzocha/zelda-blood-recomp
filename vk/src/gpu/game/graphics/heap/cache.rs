//! Bounded exact snapshot reuse; target resource contents are never cached here.
use super::{Bound, key::Key};
use quick_cache::{DefaultHashBuilder, Lifecycle, Weighter, unsync};
use std::sync::Mutex;

const MAX_BYTES: u64 = 64 * 1024 * 1024;
// Charge at least this much for a tiny snapshot to bound cache metadata
// without making entry count an independent eviction policy.
const MIN_ENTRY_BYTES: u64 = 4 * 1024;

struct Snapshot {
    bound: Bound,
    weight: u64,
}

struct SnapshotWeight;

impl Weighter<Key, Snapshot> for SnapshotWeight {
    fn weight(&self, _: &Key, snapshot: &Snapshot) -> u64 {
        snapshot.weight
    }
}

struct Retire;

impl Lifecycle<Key, Snapshot> for Retire {
    type RequestState = Vec<(Key, Snapshot)>;

    fn on_evict(&self, retired: &mut Self::RequestState, key: Key, snapshot: Snapshot) {
        retired.push((key, snapshot));
    }
}

pub(in crate::gpu::game::graphics) struct Cache {
    entries: Mutex<unsync::Cache<Key, Snapshot, SnapshotWeight, DefaultHashBuilder, Retire>>,
}

impl Default for Cache {
    fn default() -> Self {
        Self {
            // The estimate sizes non-resident hash history, not admission.
            entries: Mutex::new(unsync::Cache::with(
                1024,
                MAX_BYTES,
                SnapshotWeight,
                Default::default(),
                Retire,
            )),
        }
    }
}

impl Cache {
    pub(super) fn get(&self, key: &Key) -> Option<Bound> {
        let entries = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        entries.get(key).map(|entry| entry.bound.clone())
    }

    pub(super) fn insert(&self, key: Key, bound: Bound) {
        let weight =
            (bound.storage.bytes + key.retained_bytes() as u64 + size_of::<Snapshot>() as u64)
                .max(MIN_ENTRY_BYTES);
        let mut retired = Vec::new();
        self.entries
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert_with_lifecycle(key, Snapshot { bound, weight }, &mut retired);
        // Last-owner storage drops can acquire the completed-buffer pool lock.
        drop(retired);
    }

    pub(in crate::gpu::game::graphics) fn clear(&mut self) {
        self.entries
            .get_mut()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
    }
}
