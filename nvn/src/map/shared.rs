//! One synchronized mapping index, shared only for admitted address lookups.
use super::{Epoch, Index, MapVacancy, Mapping, Parts, Resident, Rows, query};
use crate::{Error, Pool, allocation::Span};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};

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

    pub fn tail(&self, guest: u64) -> Result<(Arc<Mapping>, Span), Error> {
        if let Some(admitted) = &self.admitted {
            return query::tail(&admitted.rows, guest);
        }
        self.lock()?.tail(guest)
    }

    pub fn required(&self, start: u64, len: u64) -> Result<Resident, Error> {
        if let Some(admitted) = &self.admitted {
            return query::required(&admitted.rows, start, len);
        }
        query::required(&self.lock()?.rows, start, len)
    }

    pub fn covered(
        &self,
        start: u64,
        len: u64,
        missing: &mut Vec<MapVacancy>,
    ) -> Result<Parts, Error> {
        if let Some(admitted) = &self.admitted {
            let mut vacancies = Vec::new();
            let parts = query::covered(&admitted.rows, start, len, |_, lo, hi| {
                vacancies.push((lo, hi));
                Ok(())
            })?;
            if !vacancies.is_empty() {
                let mut index = self.lock()?;
                let same = Arc::ptr_eq(&admitted.rows, &index.rows);
                missing.extend(vacancies.into_iter().map(|(lo, hi)| {
                    if same {
                        index.register_vacancy(lo, hi)
                    } else {
                        index.vacancy(lo, hi)
                    }
                }));
            }
            return Ok(parts);
        }
        let mut index = self.lock()?;
        let rows = Arc::clone(&index.rows);
        query::covered(&rows, start, len, |_, lo, hi| {
            missing.push(index.register_vacancy(lo, hi));
            Ok(())
        })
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

    pub fn mapping_end(&self, base: u64) -> Result<u64, Error> {
        let index = self.lock()?;
        index
            .rows
            .get(&base)
            .map(|row| row.end())
            .ok_or(Error::Address(base))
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
        used: &mut platform::fast_hash::FastHashMap<u64, Arc<Mapping>>,
    ) -> Result<Vec<Span>, Error> {
        if let Some(admitted) = &self.admitted {
            return query::resolve(&admitted.rows, start, len, used);
        }
        self.lock()?.resolve(start, len, used)
    }
}
