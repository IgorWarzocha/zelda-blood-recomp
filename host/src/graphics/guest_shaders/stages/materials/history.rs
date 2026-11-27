//! Capture-only scalar keys establish eviction revisit distance. No material,
//! descriptor witness, source Arc or resource owner is retained by this history.
use super::Key;
use std::{
    collections::{HashMap, VecDeque},
    fmt,
    mem::size_of,
    sync::Arc,
};

const MAX_KEYS: usize = 4096;
const MAX_BYTES: usize = 512 * 1024;

#[derive(Default)]
pub(super) struct History {
    entries: HashMap<Arc<Key>, u64>,
    order: VecDeque<(Arc<Key>, u64, usize)>,
    bytes: usize,
    revisits: u64,
    gaps: [u64; 5],
    max_gap: u64,
}

impl History {
    pub(super) fn missing(&mut self, key: &Key, attempt: u64) {
        if !platform::frame_trace::event_enabled("nvn_stage_preparation") {
            return;
        }
        let Some(previous) = self.entries.remove(key) else {
            return;
        };
        let gap = attempt - previous;
        self.revisits += 1;
        let bucket = [64, 256, 1024, 4096].partition_point(|&end| gap > end);
        self.gaps[bucket] += 1;
        self.max_gap = self.max_gap.max(gap);
    }

    pub(super) fn evicted(&mut self, key: Arc<Key>, attempt: u64) {
        if !platform::frame_trace::event_enabled("nvn_stage_preparation") {
            return;
        }
        // Include key allocation, scalar word capacity and conservative index
        // capacity. The source is only its 32-byte identity, never an owner.
        let bytes = size_of::<Key>() + key.words.capacity() * size_of::<Option<u32>>() + 256;
        if bytes > MAX_BYTES {
            return;
        }
        while self.order.len() >= MAX_KEYS || self.bytes + bytes > MAX_BYTES {
            let (old, at, bytes) = self.order.pop_front().expect("material key history");
            self.bytes -= bytes;
            if self.entries.get(&old) == Some(&at) {
                self.entries.remove(&old);
            }
        }
        self.entries.insert(key.clone(), attempt);
        self.order.push_back((key, attempt, bytes));
        self.bytes += bytes;
    }
}

impl fmt::Display for History {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            revisits,
            gaps: [g64, g256, g1024, g4096, larger],
            max_gap,
            bytes,
            ..
        } = self;
        write!(
            f,
            "material_evicted_key_revisits={revisits} material_revisit_gap_64={g64} material_revisit_gap_256={g256} material_revisit_gap_1024={g1024} material_revisit_gap_4096={g4096} material_revisit_gap_larger={larger} material_revisit_gap_max={max_gap} material_history_bytes={bytes}"
        )
    }
}
