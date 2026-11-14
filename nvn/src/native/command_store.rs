//! One recording owner shared by frontend lifecycle and CPU-only emission.
use super::{Error, fast_map::FastMap};
use crate::CommandBuffer;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Clone, Default)]
pub(super) struct CommandStore(Arc<Mutex<FastMap<u64, CommandBuffer>>>);

pub(super) struct Command<'a> {
    map: MutexGuard<'a, FastMap<u64, CommandBuffer>>,
    address: u64,
}

impl CommandStore {
    pub fn insert(&self, address: u64, command: CommandBuffer) -> Result<(), Error> {
        self.0
            .lock()
            .map_err(|_| poisoned())?
            .insert(address, command);
        Ok(())
    }

    pub fn get(&self, address: &u64) -> Result<Command<'_>, Error> {
        let map = self.0.lock().map_err(|_| poisoned())?;
        if !map.contains_key(address) {
            return Err(Error::Object(*address));
        }
        Ok(Command {
            map,
            address: *address,
        })
    }

    pub fn get_mut(&self, address: &u64) -> Result<Command<'_>, Error> {
        self.get(address)
    }
}

impl Deref for Command<'_> {
    type Target = CommandBuffer;
    fn deref(&self) -> &CommandBuffer {
        &self.map[&self.address]
    }
}

impl DerefMut for Command<'_> {
    fn deref_mut(&mut self) -> &mut CommandBuffer {
        self.map
            .get_mut(&self.address)
            .expect("locked command identity")
    }
}

fn poisoned() -> Error {
    Error::Unsupported("NVN command recording lock poisoned".into())
}
