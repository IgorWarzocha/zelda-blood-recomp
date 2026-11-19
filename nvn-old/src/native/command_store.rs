//! Stable per-address recording owners, shared by CPU and frontend dispatch.
use super::{Error, fast_map::FastMap};
use crate::CommandBuffer;
use std::collections::hash_map::Entry;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

#[derive(Clone, Default)]
pub(super) struct CommandStore(Arc<Store>);

#[derive(Default)]
struct Store {
    commands: RwLock<FastMap<u64, Arc<Mutex<CommandBuffer>>>>,
    poisoned: AtomicBool,
}

impl CommandStore {
    pub fn insert(&self, address: u64, command: CommandBuffer) -> Result<(), Error> {
        let slot = match self.slot(address)? {
            Some(slot) => slot,
            None => {
                let mut map = self.0.commands.write().map_err(|_| poisoned())?;
                self.healthy()?;
                match map.entry(address) {
                    Entry::Vacant(entry) => {
                        entry.insert(Arc::new(Mutex::new(command)));
                        return Ok(());
                    }
                    Entry::Occupied(entry) => entry.get().clone(),
                }
            }
        };
        // Reinitialization changes contents, never the address's stable slot.
        // A captured owner therefore orders against every later incarnation.
        let mut owner = slot.lock().map_err(|_| poisoned())?;
        self.healthy()?;
        let _panic = PoisonOnPanic(&self.0.poisoned);
        *owner = command;
        Ok(())
    }

    /// Keep the address's stable owner until the operation returns. The map
    /// lock covers only cloning that owner, never recording, allocation,
    /// publication or waiting for another operation on this command buffer.
    /// The closure must not enter guest code, visibility work or this store again.
    pub fn with<R>(
        &self,
        address: u64,
        body: impl FnOnce(&mut CommandBuffer) -> Result<R, Error>,
    ) -> Result<R, Error> {
        self.capture_with(address, || Ok(()), |command, ()| body(command))
    }

    /// The caller admits every CPU operand before this loan. Capture uses
    /// only nonfaulting AddressSpace reads; no visibility or callback can run
    /// while a command owner is held. No AddressSpace owner takes this store.
    /// Pin identity and same-buffer lifecycle through capture and emission,
    /// while retaining the original read-before-object-error ordering.
    pub fn capture_with<T, R>(
        &self,
        address: u64,
        capture: impl FnOnce() -> Result<T, Error>,
        body: impl FnOnce(&mut CommandBuffer, T) -> Result<R, Error>,
    ) -> Result<R, Error> {
        // This adapter always provides a value, including its original error.
        let result = self.try_capture_with(address, || capture().map(Some), body)?;
        Ok(result.expect("required command capture"))
    }

    /// A nonfaulting capture that cannot use its selected source returns None
    /// without emitting a record or masking an eventual admitted memory error.
    pub fn try_capture_with<T, R>(
        &self,
        address: u64,
        capture: impl FnOnce() -> Result<Option<T>, Error>,
        body: impl FnOnce(&mut CommandBuffer, T) -> Result<R, Error>,
    ) -> Result<Option<R>, Error> {
        // RwLock readers do not poison the registry on unwind. Preserve the
        // previous shared recording-failure boundary across independent owners.
        let _panic = PoisonOnPanic(&self.0.poisoned);
        let slot = match self
            .slot(address)
            .and_then(|slot| slot.ok_or(Error::Object(address)))
        {
            Ok(slot) => slot,
            Err(error) => {
                return match capture()? {
                    Some(_) => Err(error),
                    None => Ok(None),
                };
            }
        };
        let command = slot.lock().map_err(|_| poisoned());
        let Some(input) = capture()? else {
            return Ok(None);
        };
        let mut command = command?;
        self.healthy()?;
        body(&mut command, input).map(Some)
    }

    fn slot(&self, address: u64) -> Result<Option<Arc<Mutex<CommandBuffer>>>, Error> {
        let map = self.0.commands.read().map_err(|_| poisoned())?;
        self.healthy()?;
        Ok(map.get(&address).cloned())
    }

    fn healthy(&self) -> Result<(), Error> {
        if self.0.poisoned.load(Ordering::Acquire) {
            Err(poisoned())
        } else {
            Ok(())
        }
    }
}

struct PoisonOnPanic<'a>(&'a AtomicBool);

impl Drop for PoisonOnPanic<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.store(true, Ordering::Release);
        }
    }
}

fn poisoned() -> Error {
    Error::Unsupported("NVN command recording lock poisoned".into())
}
