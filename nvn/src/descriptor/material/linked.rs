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
    retained: Option<Retained>,
    referenced: bool,
    queued: bool,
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

    pub(super) fn get(&mut self, key: &[usize]) -> Option<Arc<Material>> {
        let entry = self.entries.get_mut(key)?;
        let material = entry.material.upgrade()?;
        entry.referenced = true;
        if entry.retained.is_none() {
            self.keep(key, &material);
        }
        Some(material)
    }

    pub(super) fn insert(&mut self, key: Vec<usize>, material: &Arc<Material>) {
        if self.entries.len() >= self.next_cleanup.max(32) {
            self.entries
                .retain(|_, entry| entry.material.strong_count() != 0);
            self.order
                .retain(|key| self.entries.get(key).is_some_and(|entry| entry.queued));
            self.next_cleanup = self.entries.len().saturating_mul(2).max(32);
        }
        let key: Arc<[usize]> = key.into();
        let entry = self.entries.entry(key.clone()).or_insert_with(|| Entry {
            material: Weak::new(),
            retained: None,
            referenced: false,
            queued: false,
        });
        if let Some(old) = entry.retained.take() {
            self.bytes -= old.bytes;
        }
        entry.material = Arc::downgrade(material);
        entry.referenced = true;
        self.keep(&key, material);
    }

    fn keep(&mut self, key: &[usize], material: &Arc<Material>) {
        let bytes = charge(material)
            + size_of_val(key)
            + 2 * size_of::<usize>()
            + size_of::<Entry>()
            + 2 * size_of::<Arc<[usize]>>();
        if bytes > LOCAL_BYTES {
            return;
        }
        while self.bytes + bytes > LOCAL_BYTES {
            if !self.evict() {
                return;
            }
        }
        while RETAINED_BYTES
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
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
        + material.buffers.capacity() * size_of::<PhysicalUse>()
        + material.sparse.len() * 64
        + material
            .ordinals
            .as_ref()
            .map_or(0, |values| size_of_val(values.as_ref()))
}

impl Selections {
    pub(super) fn metadata_payload(&self) -> (usize, usize) {
        let bytes = self
            .entries
            .keys()
            .map(|key| size_of_val(key.as_ref()) + 2 * size_of::<usize>())
            .sum();
        (
            bytes,
            self.entries.capacity() * size_of::<(Arc<[usize]>, Entry)>()
                + self.order.capacity() * size_of::<Arc<[usize]>>(),
        )
    }

    pub(super) fn visit_metadata(&self, visit: &mut impl FnMut(usize, usize, usize) -> bool) {
        for entry in self.entries.values() {
            if let Some(retained) = &entry.retained {
                super::footprint::material(&retained._material, visit);
            }
        }
    }
}
