//! An exact selection belongs to its immutable logical material, not the
//! lifetime of one linked command buffer. In-flight users remain weak-cache
//! hits after bounded retained ownership is evicted.
use super::*;
use std::{
    mem::{size_of, size_of_val},
    sync::{
        Weak,
        atomic::{AtomicU64, AtomicUsize, Ordering},
    },
};

const LOCAL_BYTES: usize = 4 * 1024 * 1024;
const TOTAL_BYTES: usize = 128 * 1024 * 1024;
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
    touched: u64,
}

#[derive(Default)]
pub(super) struct Selections {
    entries: HashMap<Vec<usize>, Entry>,
    bytes: usize,
    epoch: u64,
}

impl Selections {
    pub(super) fn get(&mut self, key: &[usize]) -> Option<Arc<Material>> {
        let entry = self.entries.get_mut(key)?;
        let material = entry.material.upgrade()?;
        self.epoch = self.epoch.wrapping_add(1);
        entry.touched = self.epoch;
        if entry.retained.is_none() {
            self.keep(key, &material);
        }
        Some(material)
    }

    pub(super) fn insert(&mut self, key: Vec<usize>, material: &Arc<Material>) {
        if self.entries.len() >= 32 {
            self.entries
                .retain(|_, entry| entry.material.strong_count() != 0);
        }
        self.epoch = self.epoch.wrapping_add(1);
        self.entries.insert(
            key.clone(),
            Entry {
                material: Arc::downgrade(material),
                retained: None,
                touched: self.epoch,
            },
        );
        self.keep(&key, material);
    }

    fn keep(&mut self, key: &[usize], material: &Arc<Material>) {
        let bytes = charge(material) + size_of_val(key) + size_of::<Entry>();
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
        self.entries.get_mut(key).unwrap().retained = Some(Retained {
            _material: material.clone(),
            bytes,
        });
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
        let Some(entry) = self
            .entries
            .values_mut()
            .filter(|entry| entry.retained.is_some())
            .min_by_key(|entry| entry.touched)
        else {
            return false;
        };
        let retained = entry.retained.take().unwrap();
        self.bytes -= retained.bytes;
        true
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
            .map(|key| key.capacity() * size_of::<usize>())
            .sum();
        (
            bytes,
            self.entries.capacity() * size_of::<(Vec<usize>, Entry)>(),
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
