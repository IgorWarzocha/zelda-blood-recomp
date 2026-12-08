//! Reuse storage, not SDK objects or texture views. The key never crosses
//! virtual wrappers: their subsequent remap and retirement checks are distinct.
use super::*;
use platform::fast_hash::FastHashMap;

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

    fn storage_key(&self, image_storage: bool) -> Key {
        Key {
            pool: self.owner.pool.serial,
            storage: self.storage,
            desc: self.desc,
            image_storage,
        }
    }
}

pub(super) enum Shared {
    Surface(nvn::Surface),
}

struct Entry {
    surface: nvn::WeakSurface,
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
}

impl Cache {
    pub fn external_seed(&mut self) -> Result<(), BootFault> {
        self.external = add(self.external, 1)?;
        Ok(())
    }

    pub fn reuse(&mut self, key: Key, _unused: Option<()>) -> Option<Shared> {
        let e = self.entries.get(&key)?;
        if self.external != e.external || !e.witnesses_current() {
            return None;
        }
        let surface = e.surface.upgrade()?;
        Some(Shared::Surface(surface))
    }

    pub fn install_device(
        &mut self,
        key: Key,
        witnesses: Box<[nvn::WeakMapWitness]>,
        surface: &nvn::Surface,
    ) {
        self.installs += 1;
        if self.entries.len() >= 1024 && self.installs.is_multiple_of(256) {
            self.entries
                .retain(|_, entry| entry.witnesses_current() && entry.surface.is_live());
        }
        self.entries.insert(
            key,
            Entry {
                surface: surface.downgrade(),
                external: self.external,
                witnesses,
            },
        );
    }
}
