//! Reuse storage, not SDK objects or texture views. The key never crosses
//! virtual wrappers: their subsequent remap and retirement checks are distinct.
use super::*;
use memory::CpuSourceStamp;
use std::{collections::HashMap, sync::Weak};

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(super) struct Key {
    pool: u64,
    storage: u64,
    desc: TexDesc,
    mapping: u64,
}

impl TextureBinding {
    pub(super) fn share_key(&self, device: &nvn::Preparation) -> Result<Option<Key>, BootFault> {
        let pool = &self.owner.pool;
        let mapping = if pool.is_virtual() {
            match device.binding(self.storage, self.layout.size) {
                Ok(_) => device.mapping_cut().0,
                Err(nvn::Error::Address(_) | nvn::Error::DiscontiguousBinding) => return Ok(None),
                Err(e) => return Err(fault(e)),
            }
        } else {
            0
        };
        Ok(Some(self.storage_key(mapping)))
    }

    /// The admitted preparation lease keeps this original pool and external
    /// initializer epoch fixed. This lends storage, never current byte authority.
    pub(super) fn lend_device_surface(
        &self,
        device: &nvn::Preparation,
    ) -> Result<Option<nvn::Surface>, BootFault> {
        if self.owner.pool.source.is_some() {
            return Ok(None);
        }
        let virtual_pool = self.owner.pool.is_virtual();
        // A matching virtual entry was published only after share_key proved
        // the complete canonical binding. New mappings cannot replace those
        // rows; removal advances this original epoch. The admitted metadata
        // lease excludes removal until the detached readers finish.
        let mapping = if virtual_pool {
            device.mapping_revision()
        } else {
            0
        };
        self.owner
            .shared
            .lock()
            .map_err(fault)?
            .lend_device(self.storage_key(mapping), virtual_pool)
    }

    fn storage_key(&self, mapping: u64) -> Key {
        Key {
            pool: self.owner.pool.serial,
            storage: self.storage,
            desc: self.desc,
            mapping,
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
}

#[derive(Default)]
pub(super) struct Cache {
    entries: HashMap<Key, Entry>,
    external: u64,
    installs: u64,
    hits: u64,
    bytes: u64,
    loan_requests: u64,
    loan_hits: u64,
    virtual_requests: u64,
    virtual_hits: u64,
}

impl Cache {
    // Packaged GPU-only initializers write the raw allocation outside the
    // alias plan, potentially via another virtual wrapper.
    pub fn external_seed(&mut self) -> Result<(), BootFault> {
        self.external = add(self.external, 1)?;
        Ok(())
    }

    pub fn reuse(
        &mut self,
        key: Key,
        memory: Option<&mut memory::AddressSpace>,
    ) -> Result<Option<Shared>, BootFault> {
        let Some(e) = self.entries.get(&key) else {
            return Ok(None);
        };
        if self.external != e.external {
            return Ok(None);
        }
        let unchanged = |memory: &mut memory::AddressSpace, stamp: &CpuSourceStamp| {
            memory
                .cpu_source_unchanged(stamp)
                .map_err(|detail| BootFault::Memory { detail })
        };
        let surface = match &e.owner {
            Owner::Packed(owner) => {
                let (Some(initial), Some(memory)) = (owner.upgrade(), memory) else {
                    return Ok(None);
                };
                let Some(stamp) = &initial.stamp else {
                    return Ok(None);
                };
                return Ok(unchanged(memory, stamp)?.then_some(Shared::Packed(initial)));
            }
            Owner::Surface {
                surface,
                seed,
                writer,
            } => {
                let Some(surface) = surface.upgrade() else {
                    return Ok(None);
                };
                let current = match (seed, memory) {
                    (Seed::Device, None) => true,
                    (Seed::Cpu(stamp), Some(m)) if surface.last_write_value() == *writer => {
                        unchanged(m, stamp)?
                    }
                    _ => false,
                };
                if !current {
                    return Ok(None);
                }
                surface
            }
        };
        self.hits += 1;
        self.bytes += surface.allocation_bytes();
        if self.hits.is_power_of_two() {
            eprintln!(
                "nvn.image_share uses={} allocation_bytes_avoided={}",
                self.hits, self.bytes
            );
        }
        Ok(Some(Shared::Surface(surface)))
    }

    fn lend_device(
        &mut self,
        key: Key,
        virtual_pool: bool,
    ) -> Result<Option<nvn::Surface>, BootFault> {
        let surface = match self.reuse(key, None)? {
            Some(Shared::Surface(surface)) => Some(surface),
            _ => None,
        };
        self.loan_requests += 1;
        self.loan_hits += u64::from(surface.is_some());
        self.virtual_requests += u64::from(virtual_pool);
        self.virtual_hits += u64::from(virtual_pool && surface.is_some());
        if self.loan_requests.is_power_of_two() || self.loan_requests % 64 == 0 {
            platform::frame_trace::event(
                "nvn_shared_image_loan",
                format_args!(
                    "requests={} hits={} physical_requests={} physical_hits={} virtual_requests={} virtual_hits={}",
                    self.loan_requests,
                    self.loan_hits,
                    self.loan_requests - self.virtual_requests,
                    self.loan_hits - self.virtual_hits,
                    self.virtual_requests,
                    self.virtual_hits,
                ),
            );
        }
        Ok(surface)
    }

    pub fn enroll_cpu(&mut self, key: Key, seed: &Arc<image::CpuSeed>) {
        self.insert(key, Owner::Packed(Arc::downgrade(seed)));
    }

    pub fn publish_cpu(&mut self, key: Key, seed: &Arc<image::CpuSeed>, surface: &nvn::Surface) {
        let Some(stamp) = seed.stamp.clone() else {
            return;
        };
        let Some(entry) = self.entries.get_mut(&key) else {
            return;
        };
        if matches!(&entry.owner, Owner::Packed(current) if current.as_ptr() == Arc::as_ptr(seed)) {
            entry.owner = Owner::Surface {
                surface: surface.downgrade(),
                seed: Seed::Cpu(stamp),
                writer: surface.last_write_value(),
            };
        }
    }

    pub fn install_device(&mut self, key: Key, surface: &nvn::Surface) {
        self.insert(
            key,
            Owner::Surface {
                surface: surface.downgrade(),
                seed: Seed::Device,
                writer: surface.last_write_value(),
            },
        );
    }

    fn insert(&mut self, key: Key, owner: Owner) {
        self.installs += 1;
        if self.installs % 256 == 0 {
            self.entries.retain(|_, e| match &e.owner {
                Owner::Packed(seed) => seed.strong_count() != 0,
                Owner::Surface { surface, .. } => surface.is_live(),
            });
        }
        self.entries.insert(
            key,
            Entry {
                owner,
                external: self.external,
            },
        );
    }
}
