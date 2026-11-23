//! One synchronized mapping index, shared only for admitted address lookups.
use super::{Epoch, Index, MapVacancy, Mapping, Resident, Rows, query};
use crate::{Error, Pool, allocation::Span};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, MutexGuard, TryLockError},
};

#[derive(Clone)]
pub(crate) struct Maps {
    index: Arc<Mutex<Index>>,
    pub epoch: Epoch,
    admitted: Option<Arc<Admitted>>,
}

struct Admitted {
    rows: Arc<Rows>,
    revision: u64,
    inserted: u64,
}

impl Default for Maps {
    fn default() -> Self {
        let index = Index::default();
        Self {
            epoch: index.epoch.clone(),
            index: Arc::new(Mutex::new(index)),
            admitted: None,
        }
    }
}

impl Maps {
    /// Lend the original immutable row owner at queue admission. Mutations
    /// retain every Mapping identity and copy the index only while it is lent.
    pub fn admit(&self) -> Result<Self, Error> {
        let index = self.lock()?;
        Ok(Self {
            index: self.index.clone(),
            epoch: self.epoch.clone(),
            admitted: Some(Arc::new(Admitted {
                rows: index.rows.clone(),
                revision: index.revision,
                inserted: self
                    .epoch
                    .0
                    .inserted
                    .load(std::sync::atomic::Ordering::Relaxed),
            })),
        })
    }

    pub fn tail(&self, guest: u64) -> Result<(Arc<Mapping>, Span, u64), Error> {
        if let Some(admitted) = &self.admitted {
            let (row, span) = query::tail(&admitted.rows, guest)?;
            return Ok((row, span, admitted.revision));
        }
        let index = self.lock()?;
        let (row, span) = index.tail(guest)?;
        Ok((row, span, index.revision))
    }

    pub fn covered(
        &self,
        start: u64,
        len: u64,
        missing: &mut Vec<MapVacancy>,
    ) -> Result<(Vec<Resident>, u64), Error> {
        let mut index = self.lock()?;
        if let Some(admitted) = &self.admitted {
            if Arc::ptr_eq(&admitted.rows, &index.rows) {
                return Ok((index.covered(start, len, missing)?, admitted.revision));
            }
            let rows = query::covered(&admitted.rows, start, len, |lo, hi| {
                missing.push(index.vacancy(lo, hi));
            })?;
            return Ok((rows, admitted.revision));
        }
        Ok((index.covered(start, len, missing)?, index.revision))
    }

    pub fn resolve_at(
        &self,
        start: u64,
        len: u64,
        used: &mut BTreeMap<u64, Arc<Mapping>>,
    ) -> Result<(Vec<Span>, u64), Error> {
        if let Some(admitted) = &self.admitted {
            return Ok((
                query::resolve(&admitted.rows, start, len, used)?,
                admitted.revision,
            ));
        }
        let index = self.lock()?;
        Ok((index.resolve(start, len, used)?, index.revision))
    }

    pub fn revision(&self) -> u64 {
        self.epoch.revision()
    }

    pub fn cut(&self) -> (u64, u64) {
        self.admitted.as_ref().map_or_else(
            || {
                (
                    self.revision(),
                    self.epoch
                        .0
                        .inserted
                        .load(std::sync::atomic::Ordering::Acquire),
                )
            },
            |admitted| (admitted.revision, admitted.inserted),
        )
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
        if self.admitted.is_some() {
            return Err(Error::Invalid("mapping mutation through admitted reader"));
        }
        self.lock()?.map(start, pool, offset, len)
    }

    pub fn unmap(&mut self, base: u64) -> Result<(), Error> {
        if self.admitted.is_some() {
            return Err(Error::Invalid("mapping mutation through admitted reader"));
        }
        self.lock()?.unmap(base)
    }

    pub fn resolve(
        &self,
        start: u64,
        len: u64,
        used: &mut BTreeMap<u64, Arc<Mapping>>,
    ) -> Result<Vec<Span>, Error> {
        self.resolve_at(start, len, used).map(|(spans, _)| spans)
    }
}
