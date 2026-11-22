//! Byte accounting follows retained allocations; shared row owners count once.
//! Revoked entries keep a conservative charge until replacement or eviction;
//! accounting receipts themselves cannot preserve the retired product.
use super::{CheckedView, Descriptors, Key, MIN_ROWS};
use crate::graphics::guest_shaders::{
    descriptors::{CatalogueRows, PackedRows, RowPage, SamplerRows},
    resident::Material,
};
use std::{
    collections::HashMap,
    mem::size_of,
    sync::{Arc, Weak},
};

// Optional metadata ownership spans the measured multi-frame key reuse window.
// Physical backing remains independently bounded; neither limit grants reuse.
pub(super) const METADATA_BYTES: usize = 512 * 1024 * 1024;
pub(super) const STORAGE_BYTES: u64 = 256 * 1024 * 1024;

enum SharedOwner {
    Catalogue(Weak<CatalogueRows<CheckedView>>),
    Page(Weak<RowPage<CheckedView>>),
    Native(Weak<nvn::SampledRows>),
    Complete(Weak<nvn::SampledArray>),
    Samplers(Weak<SamplerRows>),
    Packed(Weak<PackedRows>),
    TextureEffects(Weak<nvn::TextureEffects>),
}
struct Shared {
    owner: SharedOwner,
    bytes: usize,
    rows: usize,
}
impl Shared {
    fn identity(&self) -> usize {
        match &self.owner {
            SharedOwner::Catalogue(owner) => owner.as_ptr() as usize,
            SharedOwner::Page(owner) => owner.as_ptr() as usize,
            SharedOwner::Native(owner) => owner.as_ptr() as usize,
            SharedOwner::Complete(owner) => owner.as_ptr() as usize,
            SharedOwner::Samplers(owner) => owner.as_ptr() as usize,
            SharedOwner::Packed(owner) => owner.as_ptr() as usize,
            SharedOwner::TextureEffects(owner) => owner.as_ptr() as usize,
        }
    }

    fn children(&self) -> Vec<Self> {
        if let SharedOwner::Complete(owner) = &self.owner {
            return owner.upgrade().map_or_else(Vec::new, |owner| {
                owner
                    .shared_texture_effects()
                    .map(|effects| Self {
                        owner: SharedOwner::TextureEffects(Arc::downgrade(effects)),
                        bytes: effects.retained_metadata_bytes(),
                        rows: 0,
                    })
                    .collect()
            });
        }
        let SharedOwner::Catalogue(owner) = &self.owner else {
            return Vec::new();
        };
        let Some(owner) = owner.upgrade() else {
            return Vec::new();
        };
        owner
            .entries
            .pages
            .iter()
            .map(|page| Self {
                owner: SharedOwner::Page(Arc::downgrade(page)),
                bytes: page.retained_bytes(),
                rows: 0,
            })
            .collect()
    }

    fn packed(shared: &mut Vec<Self>, owner: &Arc<PackedRows>) {
        let id = Arc::as_ptr(owner) as usize;
        if !shared.iter().any(|old| old.identity() == id) {
            shared.push(Self {
                owner: SharedOwner::Packed(Arc::downgrade(owner)),
                bytes: owner.retained_bytes(),
                rows: 0,
            });
        }
    }
}

pub(super) struct Charge {
    private_rows: usize,
    parts: [usize; 5],
    // Weak control blocks keep allocation identities unrecyclable without
    // preserving obsolete descriptor books or GPU resource ownership.
    shared: Vec<Shared>,
    private_bytes: usize,
    cached_bytes: usize,
    storage: Vec<nvn::AllocationWitness>,
    pub owner: Weak<Material>,
    pub revision: usize,
    pub witnesses: usize,
}

impl Charge {
    pub(super) fn retired(key: &Key, cached_bytes: usize) -> Self {
        Self {
            private_rows: 0,
            parts: [0; 5],
            shared: Vec::new(),
            private_bytes: key_bytes(key) + cached_bytes,
            cached_bytes,
            storage: Vec::new(),
            owner: Weak::new(),
            revision: 0,
            witnesses: 0,
        }
    }

    pub(super) fn new(descriptors: &Descriptors<CheckedView>, words: usize) -> Self {
        let mut parts = [words, 0, 0, 0, 0];
        let mut shared: Vec<Shared> = Vec::new();
        for group in &descriptors.images {
            if let Some(owner) = group.elements.catalogue_owner() {
                let id = Arc::as_ptr(owner) as usize;
                if !shared.iter().any(|old| old.identity() == id) {
                    shared.push(Shared {
                        owner: SharedOwner::Catalogue(Arc::downgrade(owner)),
                        bytes: owner.retained_bytes(),
                        rows: group.elements.len(),
                    });
                }
                if let Some(native) = owner.native.get() {
                    let id = Arc::as_ptr(native) as usize;
                    if !shared.iter().any(|old| old.identity() == id) {
                        shared.push(Shared {
                            owner: SharedOwner::Native(Arc::downgrade(native)),
                            bytes: native.retained_metadata_bytes(),
                            rows: 0,
                        });
                    }
                }
                if let Some(complete) = owner.complete.get() {
                    let id = Arc::as_ptr(complete) as usize;
                    if !shared.iter().any(|old| old.identity() == id) {
                        shared.push(Shared {
                            owner: SharedOwner::Complete(Arc::downgrade(complete)),
                            bytes: complete.retained_metadata_bytes(),
                            rows: 0,
                        });
                    }
                }
                Shared::packed(&mut shared, owner.packed_owner());
                parts[2] += 1 + group.declaration.instructions.len();
            } else {
                parts[1] += group.elements.len();
            }
        }
        if let Some((_, owner)) = &descriptors.samplers {
            parts[3] = owner.entries.len();
            shared.push(Shared {
                owner: SharedOwner::Samplers(Arc::downgrade(owner)),
                bytes: owner.retained_bytes(),
                rows: 0,
            });
            if let Some(packed) = owner.packed_owner() {
                Shared::packed(&mut shared, packed);
            }
        }
        let private_rows = parts.iter().sum::<usize>();
        parts[4] = MIN_ROWS.saturating_sub(private_rows);
        Self {
            private_rows: private_rows.max(MIN_ROWS),
            parts,
            shared,
            private_bytes: 0,
            cached_bytes: 0,
            storage: Vec::new(),
            owner: Weak::new(),
            revision: 0,
            witnesses: 0,
        }
    }

    pub(super) fn from_material(
        material: &Arc<Material>,
        key: &Key,
        witnesses: usize,
        cached_bytes: usize,
    ) -> Self {
        // Read before capacities: concurrent publication must leave a newer
        // revision to refresh, never stamp an older snapshot as current.
        let revision = material.metadata_revision();
        let mut charge = Self::new(&material.descriptors, key.words.len());
        // Native effects are immutable original-view products. Charge one
        // allocation across all resident material borrowers, without keeping it alive.
        for owner in material.shared_texture_effects() {
            let id = Arc::as_ptr(owner) as usize;
            if !charge.shared.iter().any(|old| old.identity() == id) {
                charge.shared.push(Shared {
                    owner: SharedOwner::TextureEffects(Arc::downgrade(owner)),
                    bytes: owner.retained_metadata_bytes(),
                    rows: 0,
                });
            }
        }
        charge.storage = material.storage();
        charge.owner = Arc::downgrade(material);
        charge.revision = revision;
        charge.witnesses = witnesses;
        charge.cached_bytes = cached_bytes;
        charge.private_bytes = material.private_bytes()
            + key_bytes(key)
            + size_of::<super::Product>()
            + 2 * size_of::<usize>()
            + witnesses * size_of::<crate::graphics::guest_memory::DescriptorWitness>()
            + 2 * size_of::<usize>()
            + cached_bytes
            + charge.shared.capacity() * size_of::<Shared>()
            + charge.storage.capacity() * size_of::<nvn::AllocationWitness>();
        charge
    }

    pub(super) fn measure(&self, out: &mut crate::graphics::guest_shaders::footprint::Footprint) {
        out.private += self.shared.capacity() * size_of::<Shared>()
            + self.storage.capacity() * size_of::<nvn::AllocationWitness>();
    }

    pub(super) fn oversized(&self) -> bool {
        self.private_bytes + self.shared.iter().map(|s| s.bytes).sum::<usize>() > METADATA_BYTES
            || self.storage.iter().map(|s| s.bytes()).sum::<u64>() > STORAGE_BYTES
    }
}

fn key_bytes(key: &Key) -> usize {
    size_of::<Key>() + 2 * size_of::<usize>() + key.words.capacity() * size_of::<Option<u32>>()
}

#[derive(Default)]
struct Use {
    children: Vec<Shared>,
    references: usize,
    bytes: usize,
    rows: usize,
}
#[derive(Default)]
struct StorageUse {
    references: usize,
    bytes: u64,
}
#[derive(Default)]
pub(super) struct Retention {
    rows: usize,
    parts: [usize; 5],
    shared: HashMap<usize, Use>,
    private_bytes: usize,
    shared_bytes: usize,
    shared_index_bytes: usize,
    storage: HashMap<usize, StorageUse>,
    storage_bytes: u64,
    evicted_storage_live_bytes: u64,
}
impl Retention {
    pub(super) fn rows(&self) -> usize {
        self.rows
    }
    pub(super) fn byte_parts(&self) -> [usize; 2] {
        [self.private_bytes, self.shared_bytes]
    }
    pub(super) fn shrink_empty(&mut self) {
        if self.shared.is_empty() {
            self.shared.shrink_to_fit();
        }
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
        self.shared_index_bytes
            + 2 * self.shared.capacity() * (size_of::<(usize, Use)>() + size_of::<usize>())
            + 2 * self.storage.capacity() * (size_of::<(usize, StorageUse)>() + size_of::<usize>())
    }
    pub(super) fn breakdown(&self) -> [usize; 7] {
        let [words, direct, declarations, samplers, floor] = self.parts;
        [
            words,
            direct,
            declarations,
            samplers,
            floor,
            self.rows - self.parts.iter().sum::<usize>(),
            self.shared.values().filter(|v| v.rows != 0).count(),
        ]
    }
    pub(super) fn refresh_cached(&mut self, charge: &mut Charge, bytes: usize) {
        self.private_bytes = self.private_bytes - charge.cached_bytes + bytes;
        charge.private_bytes = charge.private_bytes - charge.cached_bytes + bytes;
        charge.cached_bytes = bytes;
    }
    pub(super) fn retain(&mut self, charge: &Charge) {
        self.rows += charge.private_rows;
        self.private_bytes += charge.private_bytes;
        for (total, value) in self.parts.iter_mut().zip(charge.parts) {
            *total += value;
        }
        for value in &charge.shared {
            self.retain_shared(value);
        }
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
        self.rows -= charge.private_rows;
        self.private_bytes -= charge.private_bytes;
        for (total, value) in self.parts.iter_mut().zip(charge.parts) {
            *total -= value;
        }
        for value in &charge.shared {
            self.release_shared(value.identity());
        }
        for value in &charge.storage {
            let key = value.identity();
            let entry = self
                .storage
                .get_mut(&key)
                .expect("retained storage byte charge");
            entry.references -= 1;
            if entry.references == 0 {
                self.storage_bytes -= entry.bytes;
                if value.has_owner() {
                    self.evicted_storage_live_bytes += entry.bytes;
                }
                self.storage.remove(&key);
            }
        }
    }
    fn retain_shared(&mut self, value: &Shared) {
        let id = value.identity();
        if !self.shared.contains_key(&id) {
            let children = value.children();
            self.shared_index_bytes += children.capacity() * size_of::<Shared>();
            for child in &children {
                self.retain_shared(child);
            }
            self.shared.insert(
                id,
                Use {
                    children,
                    ..Use::default()
                },
            );
        }
        let entry = self.shared.get_mut(&id).unwrap();
        if entry.references == 0 {
            self.rows += value.rows;
            entry.rows = value.rows;
        }
        if value.bytes > entry.bytes {
            self.shared_bytes += value.bytes - entry.bytes;
            entry.bytes = value.bytes;
        }
        entry.references += 1;
    }

    fn release_shared(&mut self, id: usize) {
        let entry = self
            .shared
            .get_mut(&id)
            .expect("retained shared byte charge");
        entry.references -= 1;
        if entry.references != 0 {
            return;
        }
        let entry = self.shared.remove(&id).unwrap();
        self.rows -= entry.rows;
        self.shared_bytes -= entry.bytes;
        self.shared_index_bytes -= entry.children.capacity() * size_of::<Shared>();
        for child in entry.children {
            self.release_shared(child.identity());
        }
    }
}
