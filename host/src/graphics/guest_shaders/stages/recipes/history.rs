//! Bounded scalar eviction history. Key equality is not resource eligibility.
//! No source, artifact, descriptor witness, recipe or physical owner is kept.
use super::super::{Entry, RootWords};
use crate::graphics::guest_shaders::{Bindings, GraphicsInterface, Launch, Range, n};
use std::{
    collections::{HashMap, VecDeque},
    fmt,
    hash::{Hash, Hasher},
    mem::size_of,
    sync::{Arc, OnceLock},
};

const MAX_KEYS: usize = 16_384;
const MAX_BYTES: usize = 64 * 1024 * 1024;

fn requested() -> bool {
    static REQUESTED: OnceLock<bool> = OnceLock::new();
    *REQUESTED
        .get_or_init(|| std::env::var("ZELDA_RECIPE_REUSE_HISTORY").is_ok_and(|value| value == "1"))
}

struct Key {
    source: [u8; 32],
    bindings: Arc<Bindings>,
    ubo_inputs: u32,
    launch: Launch,
    graphics: Option<Arc<GraphicsInterface>>,
    directories: [u64; 2],
    words: RootWords,
}

impl Key {
    fn from_entry(entry: &Entry) -> Self {
        Self {
            source: entry._source.identity(),
            bindings: entry.bindings.clone(),
            ubo_inputs: entry.ubo_inputs,
            launch: entry.launch,
            graphics: entry.graphics.clone(),
            directories: entry.descriptor_pools,
            words: entry.words,
        }
    }

    fn bytes(&self) -> usize {
        // Charge every immutable scalar table in full for each history key,
        // even when several keys share it. The index allowance covers both
        // hash and FIFO cells and their spare capacity.
        size_of::<Self>()
            + size_of::<Bindings>()
            + 256
            + size_of::<[Range; 18]>()
            + size_of::<[Range; 16]>()
            + 2 * size_of::<[u64; 128]>()
            + size_of::<[u64; 32]>()
            + size_of::<[[u32; 64]; 8]>()
            + 16 * 2 * size_of::<usize>()
            + self.graphics.as_ref().map_or(0, |graphics| {
                size_of::<GraphicsInterface>()
                    + 2 * size_of::<usize>()
                    + graphics.inputs.capacity() * size_of::<n::Io>()
                    + graphics.colors.capacity() * size_of::<n::Scalar>()
            })
    }
}

impl PartialEq for Key {
    fn eq(&self, other: &Self) -> bool {
        self.source == other.source
            && self.ubo_inputs == other.ubo_inputs
            && self.launch == other.launch
            && self.directories == other.directories
            && self.words == other.words
            && self.graphics == other.graphics
            && (Arc::ptr_eq(&self.bindings, &other.bindings)
                || (self
                    .bindings
                    .ubo
                    .selected_equal(&other.bindings.ubo, self.ubo_inputs)
                    && self.bindings.ssbo == other.bindings.ssbo
                    && self.bindings.textures == other.bindings.textures
                    && self.bindings.samplers == other.bindings.samplers
                    && self.bindings.images == other.bindings.images
                    && self.bindings.roots == other.bindings.roots))
    }
}

impl Eq for Key {}

impl Hash for Key {
    fn hash<H: Hasher>(&self, hash: &mut H) {
        self.source.hash(hash);
        self.ubo_inputs.hash(hash);
        self.launch.hash(hash);
        self.directories.hash(hash);
        (
            self.words.flags,
            self.words.alpha_reference,
            self.words.first_mesh_group,
        )
            .hash(hash);
        // The observed dominant changing field supplies a compact hash. All
        // remaining scalar fields still participate in exact equality above.
        let mut mask = self.ubo_inputs;
        while mask != 0 {
            let slot = mask.trailing_zeros() as usize;
            self.bindings.ubo[slot].hash(hash);
            mask &= mask - 1;
        }
    }
}

#[derive(Default)]
pub(in crate::graphics::guest_shaders::stages) struct History {
    entries: HashMap<Arc<Key>, u64>,
    order: VecDeque<(Arc<Key>, u64, usize)>,
    bytes: usize,
    revisits: u64,
    gaps: [u64; 6],
    max_gap: u64,
    evictions: u64,
    oversized: u64,
    wall_ns: u64,
}

impl History {
    pub(super) fn active(&mut self) -> bool {
        if requested() && platform::frame_trace::event_enabled("nvn_stage_preparation") {
            return true;
        }
        if !self.order.is_empty() {
            self.entries.clear();
            self.order.clear();
            self.bytes = 0;
        }
        false
    }

    pub(super) fn missing(&mut self, entry: &Entry, attempt: u64) {
        let begin = platform::frame_trace::now_ns();
        let key = Key::from_entry(entry);
        if let Some(previous) = self.entries.remove(&key) {
            let gap = attempt.saturating_sub(previous);
            self.revisits += 1;
            self.gaps[[64, 256, 1024, 4096, 16_384].partition_point(|&end| gap > end)] += 1;
            self.max_gap = self.max_gap.max(gap);
        }
        self.wall_ns += platform::frame_trace::now_ns().saturating_sub(begin);
    }

    pub(super) fn evicted(&mut self, entry: &Entry, attempt: u64) {
        let begin = platform::frame_trace::now_ns();
        let key = Arc::new(Key::from_entry(entry));
        let bytes = key.bytes();
        if bytes > MAX_BYTES {
            self.oversized += 1;
            self.wall_ns += platform::frame_trace::now_ns().saturating_sub(begin);
            return;
        }
        while self.order.len() >= MAX_KEYS || self.bytes + bytes > MAX_BYTES {
            let (old, at, bytes) = self.order.pop_front().expect("recipe key history");
            self.bytes -= bytes;
            if self.entries.get(&old) == Some(&at) {
                self.entries.remove(&old);
            }
            self.evictions += 1;
        }
        // Replace the key owner too, so the indexed key always has a charged
        // FIFO entry even when a logically equal key was evicted repeatedly.
        self.entries.remove(&key);
        self.entries.insert(key.clone(), attempt);
        self.order.push_back((key, attempt, bytes));
        self.bytes += bytes;
        self.wall_ns += platform::frame_trace::now_ns().saturating_sub(begin);
    }
}

impl fmt::Display for History {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            revisits,
            gaps: [g64, g256, g1024, g4096, g16384, larger],
            max_gap,
            bytes,
            evictions,
            oversized,
            wall_ns,
            ..
        } = self;
        let enabled = u8::from(requested());
        write!(
            f,
            "recipe_history_enabled={enabled} recipe_evicted_key_revisits={revisits} recipe_revisit_gap_64={g64} recipe_revisit_gap_256={g256} recipe_revisit_gap_1024={g1024} recipe_revisit_gap_4096={g4096} recipe_revisit_gap_16384={g16384} recipe_revisit_gap_larger={larger} recipe_revisit_gap_max={max_gap} recipe_history_bound_bytes={bytes} recipe_history_evictions={evictions} recipe_history_oversized={oversized} recipe_history_ns={wall_ns}"
        )
    }
}
