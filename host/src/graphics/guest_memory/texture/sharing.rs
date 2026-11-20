//! Reuse storage, not SDK objects or texture views. The key never crosses
//! virtual wrappers: their subsequent remap and retirement checks are distinct.
use super::*;
use memory::CpuSourceStamp;
use std::collections::HashMap;

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub(super) struct Key {
    pool: u64,
    storage: u64,
    desc: TexDesc,
    mapping: u64,
}

impl TextureBinding {
    pub(super) fn share_key(&self, device: &nvn::Device) -> Result<Option<Key>, BootFault> {
        let pool = &self.owner.pool;
        let mapping = if pool.is_virtual() {
            match device.binding(self.storage, self.layout.size) {
                Ok(_) => device.mapping_revision(),
                Err(nvn::Error::Address(_) | nvn::Error::DiscontiguousBinding) => return Ok(None),
                Err(e) => return Err(fault(e)),
            }
        } else {
            0
        };
        Ok(Some(Key {
            pool: pool.serial,
            storage: self.storage,
            desc: self.desc,
            mapping,
        }))
    }
}

pub(super) enum Seed {
    Cpu(CpuSourceStamp),
    /// No private initializer. The ordered raw/image ledger supplies pending
    /// producers; the canonical surface is the same GPU storage interpretation.
    Device,
}

struct Entry {
    surface: nvn::WeakSurface,
    seed: Seed,
    writer: Option<u64>,
    external: u64,
}

#[derive(Default)]
pub(super) struct Cache {
    entries: HashMap<Key, Entry>,
    external: u64,
    installs: u64,
    hits: u64,
    bytes: u64,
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
    ) -> Result<Option<nvn::Surface>, BootFault> {
        let Some(e) = self.entries.get(&key) else {
            return Ok(None);
        };
        let Some(surface) = e.surface.upgrade() else {
            return Ok(None);
        };
        if self.external != e.external {
            return Ok(None);
        }
        let current = match (&e.seed, memory) {
            (Seed::Device, None) => true,
            (Seed::Cpu(stamp), Some(m)) if surface.last_write_value() == e.writer => m
                .cpu_source_unchanged(stamp)
                .map_err(|detail| BootFault::Memory { detail })?,
            _ => false,
        };
        if !current {
            return Ok(None);
        }
        self.hits += 1;
        self.bytes += surface.allocation_bytes();
        if self.hits.is_power_of_two() {
            eprintln!(
                "nvn.image_share uses={} allocation_bytes_avoided={}",
                self.hits, self.bytes
            );
        }
        Ok(Some(surface))
    }

    pub fn install(&mut self, key: Key, surface: &nvn::Surface, seed: Seed) {
        self.installs += 1;
        if self.installs % 256 == 0 {
            self.entries.retain(|_, e| e.surface.is_live());
        }
        self.entries.insert(
            key,
            Entry {
                surface: surface.downgrade(),
                seed,
                writer: surface.last_write_value(),
                external: self.external,
            },
        );
    }
}
