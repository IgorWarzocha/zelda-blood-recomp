//! An exact selection belongs to its immutable logical material, not the
//! lifetime of one linked command buffer. In-flight users remain weak-cache
//! hits after bounded retained ownership is evicted.
use super::*;
use std::{
    collections::VecDeque,
    mem::{size_of, size_of_val},
    sync::{
        Weak,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

const LOCAL_BYTES: usize = 16 * 1024 * 1024;
const TOTAL_BYTES: usize = 256 * 1024 * 1024;
static RETAINED_BYTES: AtomicUsize = AtomicUsize::new(0);
static RETENTIONS: AtomicU64 = AtomicU64::new(0);

struct Retained {
    _material: Arc<Material>,
    bytes: usize,
}

impl Drop for Retained {
    fn drop(&mut self) {
        RETAINED_BYTES.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

struct Entry {
    material: Weak<Material>,
    effects: Effects,
    retained: Option<Retained>,
    referenced: bool,
    queued: bool,
}

#[derive(Clone)]
pub(super) struct Effects {
    pub(super) surfaces: Option<Arc<[u64]>>,
    pub(super) omitted_deferred: usize,
}

pub(super) enum Lookup {
    Empty,
    Absent,
    Dead,
    Hit(Arc<Material>, Effects, bool),
}

#[derive(Default)]
pub(super) struct Selections {
    // A successful complete resolution belongs to this exact original material.
    // This nomination never extends native image or selection retention.
    complete: Weak<Material>,
    entries: HashMap<Arc<[usize]>, Entry>,
    order: VecDeque<Arc<[usize]>>,
    bytes: usize,
    next_cleanup: usize,
}

impl Selections {
    pub(super) fn complete(&self) -> Option<Arc<Material>> {
        self.complete.upgrade()
    }

    pub(super) fn remember_complete(&mut self, material: &Arc<Material>) {
        self.complete = Arc::downgrade(material);
    }

    pub(super) fn get(&mut self, key: &[usize]) -> Lookup {
        let Some(entry) = self.entries.get_mut(key) else {
            return if self.entries.is_empty() {
                Lookup::Empty
            } else {
                Lookup::Absent
            };
        };
        let Some(material) = entry.material.upgrade() else {
            return Lookup::Dead;
        };
        let effects = entry.effects.clone();
        entry.referenced = true;
        let retained = entry.retained.is_some();
        if !retained {
            self.keep(key, &material);
        }
        Lookup::Hit(material, effects, retained)
    }

    pub(super) fn insert(&mut self, key: &[usize], material: &Arc<Material>, effects: Effects) {
        if self.entries.len() >= self.next_cleanup.max(32) {
            self.entries
                .retain(|_, entry| entry.material.strong_count() != 0);
            self.order
                .retain(|key| self.entries.get(key).is_some_and(|entry| entry.queued));
            self.next_cleanup = self.entries.len().saturating_mul(2).max(32);
        }
        let key: Arc<[usize]> = key.into();
        let old = self.entries.insert(
            key.clone(),
            Entry {
                material: Arc::downgrade(material),
                effects,
                retained: None,
                referenced: true,
                queued: false,
            },
        );
        // Insertion follows a failed weak upgrade: a live retained entry
        // can't be replaced, nor can it still be in the clock.
        debug_assert!(old.is_none_or(|entry| entry.retained.is_none() && !entry.queued));
        self.keep(&key, material);
    }

    fn keep(&mut self, key: &[usize], material: &Arc<Material>) {
        let effects = &self.entries.get(key).unwrap().effects;
        let bytes = charge(material)
            + size_of_val(key)
            + 2 * size_of::<usize>()
            + size_of::<Entry>()
            + 2 * size_of::<Arc<[usize]>>()
            + effects
                .surfaces
                .as_deref()
                .map_or(0, |ids| size_of_val(ids) + 2 * size_of::<usize>());
        if bytes > LOCAL_BYTES {
            return;
        }
        while self.bytes + bytes > LOCAL_BYTES {
            if !self.evict() {
                return;
            }
        }
        while RETAINED_BYTES
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
                current
                    .checked_add(bytes)
                    .filter(|next| *next <= TOTAL_BYTES)
            })
            .is_err()
        {
            if !self.evict() {
                return;
            }
        }
        self.bytes += bytes;
        let retained_key = self.entries.get_key_value(key).unwrap().0.clone();
        let entry = self.entries.get_mut(key).unwrap();
        entry.retained = Some(Retained {
            _material: material.clone(),
            bytes,
        });
        entry.referenced = true;
        if !entry.queued {
            entry.queued = true;
            self.order.push_back(retained_key);
        }
        let count = RETENTIONS.fetch_add(1, Ordering::Relaxed) + 1;
        if count.is_power_of_two() {
            eprintln!(
                "nvn: retained exact linked materials admissions={count} live_charge_bytes={} local_charge_bytes={}; logical owner and selected ordinals unchanged",
                RETAINED_BYTES.load(Ordering::Relaxed),
                self.bytes,
            );
        }
    }

    fn evict(&mut self) -> bool {
        // Second chance uses original shared keys. Each pressure decision is
        // amortised over admissions/hits instead of scanning all live products
        // to rediscover the oldest one for every eviction.
        while let Some(key) = self.order.pop_front() {
            let Some(entry) = self.entries.get_mut(&key) else {
                continue;
            };
            let Some(retained) = &entry.retained else {
                entry.queued = false;
                continue;
            };
            if std::mem::take(&mut entry.referenced) {
                self.order.push_back(key);
                continue;
            }
            self.bytes -= retained.bytes;
            entry.retained = None;
            entry.queued = false;
            return true;
        }
        false
    }
}

/// Charge the resolved product's own concrete arrays, including spare Vec
/// capacity and a conservative sparse-tree allowance. Catalogue alternatives
/// and referenced images/buffers are shared source owners, not new allocations.
/// This child contains no ordered groups and cannot retain its logical parent.
fn charge(material: &Material) -> usize {
    size_of::<Material>()
        + 4 * size_of::<usize>()
        + size_of_val(material.descriptors.as_ref())
        + size_of_val(material.binding_ids.as_ref())
        + size_of_val(material.samplers.as_ref())
        + size_of_val(material.arrays.as_ref())
        + size_of_val(material.heap_arrays.as_ref())
        + material.textures.retained_bytes()
        + size_of_val(material.surfaces.as_ref())
        + material.buffers.metadata_bytes()
        + material.sparse.len() * 64
        + material
            .ordinals
            .as_ref()
            .map_or(0, |values| size_of_val(values.as_ref()))
}
