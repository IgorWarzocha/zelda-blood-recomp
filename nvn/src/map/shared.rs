//! One synchronized mapping index, shared only for admitted address lookups.
use super::{Epoch, Index, Mapping};
use crate::{Error, Pool, allocation::Span};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard, TryLockError},
};

#[derive(Clone)]
pub(crate) struct Maps {
    index: Arc<Mutex<Index>>,
    pub epoch: Epoch,
}

impl Default for Maps {
    fn default() -> Self {
        let index = Index::default();
        Self {
            epoch: index.epoch.clone(),
            index: Arc::new(Mutex::new(index)),
        }
    }
}

impl Maps {
    pub fn revision(&self) -> u64 {
        self.epoch.revision()
    }

    pub fn current(&self, receipt: &Arc<Mapping>) -> bool {
        receipt.current()
    }

    fn poisoned<T>(_: T) -> Error {
        Error::Invalid("native mapping index poisoned")
    }

    pub fn lock(&self) -> Result<MutexGuard<'_, Index>, Error> {
        if !platform::frame_trace::event_enabled("nvn_preparation_owner_wait") {
            return self.index.lock().map_err(Self::poisoned);
        }
        match self.index.try_lock() {
            Ok(index) => Ok(index),
            Err(TryLockError::Poisoned(error)) => Err(Self::poisoned(error)),
            Err(TryLockError::WouldBlock) => {
                let _span = platform::frame_trace::Span::begin(
                    "nvn_preparation_owner_wait",
                    format_args!("role=mapping_index"),
                );
                self.index.lock().map_err(Self::poisoned)
            }
        }
    }

    // Only Device exposes mapping mutation. Preparation owns a clone of this
    // capability but publishes only read/receipt APIs.
    pub fn map(&mut self, start: u64, pool: &Pool, offset: u64, len: u64) -> Result<(), Error> {
        self.lock()?.map(start, pool, offset, len)
    }

    pub fn unmap(&mut self, base: u64) -> Result<(), Error> {
        self.lock()?.unmap(base)
    }

    pub fn resolve(
        &self,
        start: u64,
        len: u64,
        used: &mut BTreeMap<u64, Arc<Mapping>>,
    ) -> Result<Vec<Span>, Error> {
        self.lock()?.resolve(start, len, used)
    }
}
