//! Original stage layouts retain complete scalar graphics binding products.
//! Live packets own resources; neither a source nomination nor a schema does.
use super::*;
use platform::fast_hash::FastHashMap;
use std::mem::{size_of, size_of_val};

const TOTAL_BYTES: u64 = 64 * 1024 * 1024;
static BYTES: AtomicU64 = AtomicU64::new(0);
static BUILDS: AtomicU64 = AtomicU64::new(0);
static LENDS: AtomicU64 = AtomicU64::new(0);
static EVICTED: AtomicU64 = AtomicU64::new(0);
static PRUNED: AtomicU64 = AtomicU64::new(0);
static REFUSED: AtomicU64 = AtomicU64::new(0);

// These are exactly the capabilities consumed by graphics_schema/bucket_arrays.
// The result owns no physical device object; HeapPlan qualifies the real device.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Caps {
    heap: bool,
    partial: bool,
    limits: [u32; 5],
}
impl From<&crate::GpuCaps> for Caps {
    fn from(caps: &crate::GpuCaps) -> Self {
        let limits = &caps.limits;
        Self {
            heap: caps.graphics_descriptor_heap,
            partial: caps.partial_descriptors,
            limits: [
                limits.max_descriptor_set_samplers,
                limits.max_descriptor_set_sampled_images,
                limits.max_per_stage_descriptor_samplers,
                limits.max_per_stage_descriptor_sampled_images,
                limits.max_per_stage_resources,
            ],
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    stages: [usize; 4],
    caps: Caps,
}
struct Entry {
    // Weak original allocations exclude pointer reuse without pinning their
    // source/compiler products or making a cycle through this anchor layout.
    stages: [Option<Weak<Layout>>; 4],
    layouts: DescriptorLayout,
    schema: Arc<[BindingLayout]>,
    referenced: bool,
    bytes: usize,
}
impl Entry {
    fn live(&self) -> bool {
        self.stages
            .iter()
            .flatten()
            .all(|stage| stage.strong_count() != 0)
    }
}
impl Drop for Entry {
    fn drop(&mut self) {
        BYTES.fetch_sub(self.bytes as u64, Relaxed);
    }
}

#[derive(Default)]
pub(super) struct Combinations {
    entries: FastHashMap<Key, Entry>,
    order: VecDeque<Key>,
    next_cleanup: usize,
}
impl DescriptorLayout {
    /// Bind shape follows the exact original stage-layout tuple. Interleaved
    /// recorder sites lend the same aggregate and its native-plan proofs.
    pub fn graphics_combination(
        stages: [Option<&Self>; 4],
        caps: &crate::GpuCaps,
    ) -> (Self, Arc<[BindingLayout]>) {
        let Some(anchor) = stages.iter().flatten().next() else {
            let layouts = Self::default();
            let schema = BindingLayout::graphics_schema(&layouts, caps);
            return (layouts, schema);
        };
        let key = Key {
            stages: stages.map(|stage| stage.map_or(0, Self::identity)),
            caps: caps.into(),
        };
        // Cumulative receipts include work before the armed capture starts.
        let trace = platform::frame_trace::configured();
        let mut combinations = anchor.0.graphics.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(found) = combinations.entries.get_mut(&key) {
            // The key's Weak owners retain allocation identity, and every
            // supplied current layout is strong. Equal keys are exact owners.
            found.referenced = true;
            if trace {
                LENDS.fetch_add(1, Relaxed);
            }
            return (found.layouts.clone(), found.schema.clone());
        }
        combinations.prune(trace);
        // The aggregate is retained by its anchor stage. Never nominate it
        // through the stage index: an equal single-stage layout would point
        // back to the anchor and make its retained combinations cyclic.
        let layouts = Self::new(
            stages
                .iter()
                .flatten()
                .flat_map(|stage| stage.iter().copied())
                .collect::<Vec<_>>()
                .into(),
        );
        let schema = BindingLayout::graphics_schema(&layouts, caps);
        if trace {
            BUILDS.fetch_add(1, Relaxed);
        }
        let bytes = layouts.metadata_bytes()
            + size_of_val(schema.as_ref())
            + 2 * size_of::<usize>()
            + 4 * size_of::<(Key, Entry)>()
            + 2 * size_of::<Key>()
            + 4 * (size_of::<Layout>() + 2 * size_of::<usize>());
        if combinations.reserve(bytes, trace) {
            combinations.entries.insert(
                key,
                Entry {
                    stages: stages.map(|stage| stage.map(|stage| Arc::downgrade(&stage.0))),
                    layouts: layouts.clone(),
                    schema: schema.clone(),
                    referenced: true,
                    bytes,
                },
            );
            combinations.order.push_back(key);
        } else if trace {
            REFUSED.fetch_add(1, Relaxed);
        }
        (layouts, schema)
    }
}
impl Combinations {
    fn prune(&mut self, trace: bool) {
        if self.entries.len() < self.next_cleanup.max(16) {
            return;
        }
        self.entries.retain(|_, entry| {
            let live = entry.live();
            if !live && trace {
                PRUNED.fetch_add(1, Relaxed);
            }
            live
        });
        self.order.retain(|key| self.entries.contains_key(key));
        self.compact();
        self.next_cleanup = self.entries.len().saturating_mul(2).max(16);
    }
    fn compact(&mut self) {
        // Shrink only after a geometric occupancy drop. Per-entry conservative
        // index charge must not disappear while a former peak table stays alive.
        if self.entries.capacity() > self.entries.len().saturating_mul(2) {
            self.entries.shrink_to_fit();
        }
        if self.order.capacity() > self.order.len().saturating_mul(2) {
            self.order.shrink_to_fit();
        }
    }
    fn reserve(&mut self, bytes: usize, trace: bool) -> bool {
        let bytes = bytes as u64;
        if bytes > TOTAL_BYTES {
            return false;
        }
        // Anchors borrow from the same scalar metadata budget. At pressure,
        // reclaim only here; never take another anchor's lock for admission.
        while BYTES
            .try_update(Relaxed, Relaxed, |current| {
                current
                    .checked_add(bytes)
                    .filter(|&next| next <= TOTAL_BYTES)
            })
            .is_err()
        {
            if !self.evict(trace) {
                return false;
            }
        }
        true
    }
    fn evict(&mut self, trace: bool) -> bool {
        while let Some(key) = self.order.pop_front() {
            let entry = self.entries.get_mut(&key).unwrap();
            if std::mem::take(&mut entry.referenced) && entry.live() {
                self.order.push_back(key);
                continue;
            }
            let _old = self.entries.remove(&key).unwrap();
            self.compact();
            if trace {
                EVICTED.fetch_add(1, Relaxed);
            }
            return true;
        }
        false
    }
}
pub(super) fn totals() -> impl std::fmt::Display {
    struct Totals([u64; 6]);
    impl std::fmt::Display for Totals {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            let [builds, lends, evicted, pruned, refused, bytes] = self.0;
            write!(
                f,
                "graphics_layout_builds={builds} graphics_layout_lends={lends} graphics_layout_evictions={evicted} graphics_layout_expired={pruned} graphics_layout_refusals={refused} graphics_layout_retained_bytes={bytes}"
            )
        }
    }
    Totals([&BUILDS, &LENDS, &EVICTED, &PRUNED, &REFUSED, &BYTES].map(|v| v.load(Relaxed)))
}
