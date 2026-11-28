//! Byte accounting follows private product allocations; shared catalogues own themselves.
//! Accounting receipts cannot preserve the retired product.
use super::{Key, MIN_ROWS};
use crate::graphics::guest_shaders::resident::Material;
use std::{
    collections::HashMap,
    hash::{BuildHasherDefault, Hasher},
    mem::size_of,
    sync::{Arc, Weak},
};

// Optional metadata ownership spans the measured multi-frame key reuse window.
// Physical backing remains independently bounded; neither limit grants reuse.
pub(super) const METADATA_BYTES: usize = 512 * 1024 * 1024;
pub(super) const STORAGE_BYTES: u64 = 256 * 1024 * 1024;

#[derive(Default)]
pub(super) struct FastUsizeHash(u64);

impl Hasher for FastUsizeHash {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }
    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.0 = (self.0 ^ (i as u64)).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0 ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    #[inline]
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }
}

type StorageMap<K, V> = HashMap<K, V, BuildHasherDefault<FastUsizeHash>>;

pub(super) struct Charge {
    private_rows: usize,
    private_bytes: usize,
    cached_bytes: usize,
    storage: Vec<nvn::AllocationWitness>,
    pub owner: Weak<Material>,
    pub revision: usize,
    pub witnesses: usize,
}

impl Charge {
    pub(super) fn from_material(
        material: &Arc<Material>,
        key: &Key,
        witnesses: usize,
        cached_bytes: usize,
    ) -> Self {
        let revision = material.metadata_revision();
        let private_rows = key.words.len().max(MIN_ROWS);
        let storage = material.storage();
        let private_bytes = material.private_bytes()
            + key.retained_bytes()
            + size_of::<super::Product>()
            + 2 * size_of::<usize>()
            + witnesses * size_of::<crate::graphics::guest_memory::DescriptorWitness>()
            + 2 * size_of::<usize>()
            + cached_bytes
            + storage.capacity() * size_of::<nvn::AllocationWitness>();
        Self {
            private_rows,
            private_bytes,
            cached_bytes,
            storage,
            owner: Arc::downgrade(material),
            revision,
            witnesses,
        }
    }

    pub(super) fn oversized(&self) -> bool {
        self.private_bytes > METADATA_BYTES
            || self.storage.iter().map(|s| s.bytes()).sum::<u64>() > STORAGE_BYTES
    }
}

#[derive(Default)]
struct StorageUse {
    references: usize,
    bytes: u64,
}

#[derive(Default)]
pub(super) struct Retention {
    rows: usize,
    private_bytes: usize,
    storage: StorageMap<usize, StorageUse>,
    storage_bytes: u64,
    evicted_storage_live_bytes: u64,
}

impl Retention {
    pub(super) fn rows(&self) -> usize {
        self.rows
    }
    pub(super) fn byte_parts(&self) -> [usize; 2] {
        [self.private_bytes, 0]
    }
    pub(super) fn shrink_empty(&mut self) {
        if self.storage.is_empty() {
            self.storage.shrink_to_fit();
        }
    }
    pub(super) fn storage_bytes(&self) -> u64 {
        self.storage_bytes
    }
    pub(super) fn evicted_storage_live_bytes(&self) -> u64 {
        self.evicted_storage_live_bytes
    }
    pub(super) fn index_bytes(&self) -> usize {
        2 * self.storage.capacity() * (size_of::<(usize, StorageUse)>() + size_of::<usize>())
    }
    pub(super) fn breakdown(&self) -> [usize; 7] {
        [self.rows, 0, 0, 0, 0, 0, 0]
    }
    pub(super) fn refresh_cached(&mut self, charge: &mut Charge, bytes: usize) {
        self.private_bytes = self.private_bytes - charge.cached_bytes + bytes;
        charge.private_bytes = charge.private_bytes - charge.cached_bytes + bytes;
        charge.cached_bytes = bytes;
    }
    pub(super) fn retain(&mut self, charge: &Charge) {
        self.rows += charge.private_rows;
        self.private_bytes += charge.private_bytes;
        for value in &charge.storage {
            let entry = self.storage.entry(value.identity()).or_default();
            if entry.references == 0 {
                entry.bytes = value.bytes();
                self.storage_bytes += entry.bytes;
            }
            entry.references += 1;
        }
    }
    pub(super) fn release(&mut self, charge: &Charge) {
        let trace_storage = !charge.storage.is_empty()
            && platform::frame_trace::event_enabled("nvn_material_retention");
        self.rows -= charge.private_rows;
        self.private_bytes -= charge.private_bytes;
        for value in &charge.storage {
            let key = value.identity();
            let entry = self
                .storage
                .get_mut(&key)
                .expect("retained storage byte charge");
            entry.references -= 1;
            if entry.references == 0 {
                self.storage_bytes -= entry.bytes;
                if trace_storage && value.has_owner() {
                    self.evicted_storage_live_bytes += entry.bytes;
                }
                self.storage.remove(&key);
            }
        }
    }
}
