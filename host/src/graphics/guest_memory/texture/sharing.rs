//! Reuse storage, not SDK objects or texture views. The key never crosses
//! virtual wrappers: their subsequent remap and retirement checks are distinct.
use super::*;
use memory::{CpuSourceBytes, CpuSourceChanges, CpuSourceStamp};
use platform::fast_hash::FastHashMap;
use std::{ops::Range, sync::Weak};

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(super) struct Key {
    pool: u64,
    storage: u64,
    desc: TexDesc,
    image_storage: bool,
}

impl TextureBinding {
    pub(super) fn share_key_for(
        &self,
        device: &nvn::Preparation,
        image_storage: bool,
    ) -> Result<Option<(Key, Box<[nvn::WeakMapWitness]>)>, BootFault> {
        let image_storage = self.records_storage(image_storage)?;
        let pool = &self.owner.pool;
        let witnesses = if pool.is_virtual() {
            match device.binding(self.storage, self.layout.size) {
                Ok(slice) => slice.weak_mapping_witnesses(),
                Err(nvn::Error::Address(_) | nvn::Error::DiscontiguousBinding) => return Ok(None),
                Err(e) => return Err(fault(e)),
            }
        } else {
            Box::new([])
        };
        Ok(Some((self.storage_key(image_storage), witnesses)))
    }

    /// The admitted preparation lease keeps this original pool and external
    /// initializer epoch fixed. This lends storage, never current byte authority.
    pub(super) fn lend_device_surface_for(
        &self,
        _device: &nvn::Preparation,
        image_storage: bool,
    ) -> Result<Option<nvn::Surface>, BootFault> {
        if self.owner.pool.source.is_some() {
            return Ok(None);
        }
        let image_storage = self.records_storage(image_storage)?;
        // A matching virtual entry was published only after share_key proved
        // the complete canonical binding and retained per-page weak witnesses.
        // Unrelated virtual remaps leave this entry current; removing any of
        // its own pages invalidates its witness immediately.
        Ok(self
            .owner
            .shared
            .lock()
            .map_err(fault)?
            .lend_device(self.storage_key(image_storage)))
    }

    fn storage_key(&self, image_storage: bool) -> Key {
        Key {
            pool: self.owner.pool.serial,
            storage: self.storage,
            desc: self.desc,
            image_storage,
        }
    }
}

enum Seed {
    Cpu(CpuSourceStamp),
    /// No private initializer. The ordered raw/image ledger supplies pending
    /// producers; the canonical surface is the same GPU storage interpretation.
    Device,
}

pub(super) enum Shared {
    Surface(nvn::Surface),
    Packed(Arc<image::CpuSeed>),
}

enum Owner {
    Packed(Weak<image::CpuSeed>),
    Surface {
        surface: nvn::WeakSurface,
        seed: Seed,
        writer: Option<u64>,
    },
}

struct Entry {
    owner: Owner,
    external: u64,
    witnesses: Box<[nvn::WeakMapWitness]>,
}

impl Entry {
    fn witnesses_current(&self) -> bool {
        self.witnesses.iter().all(nvn::WeakMapWitness::current)
    }
}

#[derive(Default)]
pub(super) struct Cache {
    entries: FastHashMap<Key, Entry>,
    external: u64,
    installs: u64,
    pub(super) sampled_history: Arc<super::image::HistoryBudget>,
}

impl Cache {
    pub fn has_cpu_candidate(&self, key: Key) -> bool {
        self.entries.get(&key).is_some_and(|entry| {
            entry.external == self.external
                && entry.witnesses_current()
                && match &entry.owner {
                    Owner::Packed(seed) => seed.strong_count() != 0,
                    Owner::Surface {
                        surface,
                        seed: Seed::Cpu(_),
                        ..
                    } => surface.is_live(),
                    _ => false,
                }
        })
    }

    // Packaged GPU-only initializers write the raw allocation outside the
    // alias plan, potentially via another virtual wrapper.
    pub fn external_seed(&mut self) -> Result<(), BootFault> {
        self.external = add(self.external, 1)?;
        Ok(())
    }

    pub fn reuse(
        &mut self,
        key: Key,
        cpu: Option<(CpuSourceBytes<'_>, Range<u64>)>,
    ) -> Option<Shared> {
        let e = self.entries.get(&key)?;
        if self.external != e.external || !e.witnesses_current() {
            return None;
        }
        let unchanged = |source: CpuSourceBytes<'_>, range, stamp: &CpuSourceStamp| {
            matches!(
                source.changes(range, Some(stamp)),
                CpuSourceChanges::Unchanged
            )
        };
        let surface = match &e.owner {
            Owner::Packed(owner) => {
                let (source, range) = cpu?;
                let initial = owner.upgrade()?;
                let stamp = initial.stamp.as_ref()?;
                return unchanged(source, range, stamp).then_some(Shared::Packed(initial));
            }
            Owner::Surface {
                surface,
                seed,
                writer,
            } => {
                let surface = surface.upgrade()?;
                let current = match (seed, cpu) {
                    (Seed::Device, None) => true,
                    (Seed::Cpu(stamp), Some((source, range)))
                        if surface.last_write_value() == *writer =>
                    {
                        unchanged(source, range, stamp)
                    }
                    _ => false,
                };
                if !current {
                    return None;
                }
                surface
            }
        };
        Some(Shared::Surface(surface))
    }

    fn lend_device(&mut self, key: Key) -> Option<nvn::Surface> {
        match self.reuse(key, None) {
            Some(Shared::Surface(surface)) => Some(surface),
            _ => None,
        }
    }

    pub fn enroll_cpu(
        &mut self,
        key: Key,
        witnesses: Box<[nvn::WeakMapWitness]>,
        seed: &Arc<image::CpuSeed>,
    ) {
        self.insert(key, witnesses, Owner::Packed(Arc::downgrade(seed)));
    }

    pub fn publish_cpu(&mut self, key: Key, seed: &Arc<image::CpuSeed>, surface: &nvn::Surface) {
        let Some(stamp) = seed.stamp.clone() else {
            return;
        };
        let Some(entry) = self.entries.get_mut(&key) else {
            return;
        };
        if !entry.witnesses_current() {
            return;
        }
        if matches!(&entry.owner, Owner::Packed(current) if current.as_ptr() == Arc::as_ptr(seed)) {
            entry.owner = Owner::Surface {
                surface: surface.downgrade(),
                seed: Seed::Cpu(stamp),
                writer: surface.last_write_value(),
            };
        }
    }

    pub fn install_device(
        &mut self,
        key: Key,
        witnesses: Box<[nvn::WeakMapWitness]>,
        surface: &nvn::Surface,
    ) {
        self.insert(
            key,
            witnesses,
            Owner::Surface {
                surface: surface.downgrade(),
                seed: Seed::Device,
                writer: surface.last_write_value(),
            },
        );
    }

    fn insert(&mut self, key: Key, witnesses: Box<[nvn::WeakMapWitness]>, owner: Owner) {
        self.installs += 1;
        if self.installs % 256 == 0 {
            self.entries.retain(|_, e| {
                e.witnesses_current()
                    && match &e.owner {
                        Owner::Packed(seed) => seed.strong_count() != 0,
                        Owner::Surface { surface, .. } => surface.is_live(),
                    }
            });
        }
        self.entries.insert(
            key,
            Entry {
                owner,
                external: self.external,
                witnesses,
            },
        );
    }
}
