//! Guest VA is not a buffer identity. A compiled list holds exactly the mappings it consumed.
use crate::{Error, Pool, allocation::Span};

mod query;
mod row;
pub(crate) use query::Parts;
pub use row::BindingSpan;
mod shared;
pub(crate) use shared::Maps;
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

pub(crate) struct Mapping {
    live: AtomicBool,
    owner: Epoch,
    inserted: u64,
    pub start: u64,
    end: u64,
    cpu: Option<Option<u64>>,
    buffer: Span,
}
/// Ownership established together with the affine device range. The common
/// single mapping doesn't allocate a collection.
pub(crate) enum Owners {
    One(Arc<Mapping>),
    Run(Vec<Arc<Mapping>>),
}

impl Owners {
    fn push(&mut self, row: Arc<Mapping>) {
        match self {
            Self::One(first) => *self = Self::Run(vec![first.clone(), row]),
            Self::Run(rows) => rows.push(row),
        }
    }
}

pub(crate) struct Resident {
    pub guest: u64,
    pub span: Span,
    pub owners: Owners,
}
impl Mapping {
    pub(crate) fn contains(&self, address: u64) -> bool {
        self.start <= address && address < self.end
    }

    pub(crate) fn end(&self) -> u64 {
        self.end
    }

    /// Project through this admitted affine owner, never the current map tree.
    pub(crate) fn cpu_origin(&self) -> Option<(&Arc<crate::allocation::GuestOrigin>, u64)> {
        let origin = self.buffer.buffer.guest_origin.get()?;
        let base = self.cpu.or_else(|| {
            let physical = self.buffer.buffer.address + self.buffer.offset;
            origin.cpu_window(physical, self.buffer.len)
        })??;
        Some((origin, base))
    }

    pub(crate) fn current(&self) -> bool {
        self.live.load(Ordering::Acquire)
    }

    pub(crate) fn guest_at(&self, offset: u64) -> Option<u64> {
        self.start
            .checked_add(offset.checked_sub(self.buffer.offset)?)
    }

    pub(crate) fn referred_by(&self, query: &impl crate::ResourceQuery) -> bool {
        query.logical(self.start, self.end - self.start)
    }
}

/// Read-only lifetime of one admitted guest mapping incarnation. Keeping the
/// witness prevents allocation-identity reuse; it grants no address lookup.
#[derive(Clone)]
pub struct MapWitness(pub(crate) Arc<Mapping>);

impl MapWitness {
    pub fn current(&self) -> bool {
        self.0.current()
    }

    pub fn identity(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }
}

/// Weak read-only lifetime of one admitted guest mapping incarnation. Holds no
/// buffer or pool lease; becomes dead the moment that mapping row is removed.
#[derive(Clone)]
pub struct WeakMapWitness(pub(crate) std::sync::Weak<Mapping>);

impl WeakMapWitness {
    pub fn current(&self) -> bool {
        self.0.upgrade().is_some_and(|mapping| mapping.current())
    }
}

/// Observing a mapping generation grants no address lookup or mutation.
/// Removed owners become dead before their new generation is published.
#[derive(Clone, Default)]
pub(crate) struct Epoch(Arc<Revisions>);

#[derive(Default)]
struct Revisions {
    removed: AtomicU64,
    inserted: AtomicU64,
}

impl Epoch {
    pub fn revision(&self) -> u64 {
        self.0.removed.load(Ordering::Acquire)
    }
}

type Rows = BTreeMap<u64, Arc<Mapping>>;

#[derive(Default)]
pub(crate) struct Index {
    rows: Arc<Rows>,
    holes: BTreeMap<u64, (u64, MapVacancy)>,
    pub revision: u64,
    pub epoch: Epoch,
}

/// Truth of a vacant VA interval in this device's original mapping tree.
/// A packet which omitted it must stop being reusable if it becomes mapped.
#[derive(Clone)]
pub struct MapVacancy(Arc<AtomicBool>);
impl MapVacancy {
    pub fn current(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
    pub fn identity(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }
}
impl Index {
    pub fn map(&mut self, start: u64, pool: &Pool, offset: u64, len: u64) -> Result<(), Error> {
        let end = start.checked_add(len).ok_or(Error::Address(start))?;
        if len == 0
            || offset > pool.size()
            || len > pool.size() - offset
            || self
                .rows
                .range(..end)
                .next_back()
                .is_some_and(|(_, row)| row.end > start)
        {
            return Err(Error::Invalid("overlapping or out-of-range pool mapping"));
        }
        let inserted = self
            .epoch
            .0
            .inserted
            .load(Ordering::Relaxed)
            .checked_add(1)
            .ok_or(Error::Invalid("map insertions exhausted"))?;
        // Installing into a proven hole cannot revoke an existing mapping receipt.
        if let Some((&lo, (hi, _))) = self.holes.range(..end).next_back()
            && *hi > start
        {
            self.remove_hole(lo);
        }
        Arc::make_mut(&mut self.rows).insert(
            start,
            Arc::new(Mapping {
                live: AtomicBool::new(true),
                owner: self.epoch.clone(),
                inserted,
                start,
                end,
                cpu: pool
                    .0
                    .guest_origin
                    .get()
                    .and_then(|origin| origin.cpu_window(pool.address() + offset, len)),
                buffer: Span {
                    buffer: pool.0.clone(),
                    offset: pool.0.base_offset + offset,
                    len,
                },
            }),
        );
        self.epoch.0.inserted.store(inserted, Ordering::Release);
        Ok(())
    }
    pub fn unmap(&mut self, base: u64) -> Result<(), Error> {
        if !self.rows.contains_key(&base) {
            return Err(Error::Address(base));
        }
        self.bump()?;
        // On removal the adjacent maximal holes merge. Forget both receipts
        // so one subsequent insertion still intersects at most one cached hole.
        let end = self.rows[&base].end;
        self.remove_hole(end);
        if let Some((&lo, (hi, _))) = self.holes.range(..base).next_back()
            && *hi == base
        {
            self.remove_hole(lo);
        }
        Arc::make_mut(&mut self.rows)
            .remove(&base)
            .unwrap()
            .live
            .store(false, Ordering::Release);
        self.epoch.0.removed.store(self.revision, Ordering::Release);
        Ok(())
    }
    fn bump(&mut self) -> Result<(), Error> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or(Error::Invalid("map revision exhausted"))?;
        Ok(())
    }

    fn remove_hole(&mut self, lo: u64) {
        if let Some((_, proof)) = self.holes.remove(&lo) {
            proof.0.store(false, Ordering::Release);
        }
    }

    /// A retained row owner can contain a hole filled by a later publication.
    /// Preserve that old absence, but never publish it as current reuse proof.
    fn vacancy(&mut self, lo: u64, hi: u64) -> MapVacancy {
        if self
            .rows
            .range(..hi)
            .next_back()
            .is_some_and(|(_, row)| row.end > lo)
        {
            return MapVacancy(Arc::new(AtomicBool::new(false)));
        }
        let begin = self
            .rows
            .range(..=lo)
            .next_back()
            .map_or(0, |(_, row)| row.end);
        let end = self.rows.range(lo..).next().map_or(u64::MAX, |(&at, _)| at);
        self.register_vacancy(begin, end)
    }

    fn register_vacancy(&mut self, begin: u64, end: u64) -> MapVacancy {
        self.holes
            .entry(begin)
            .or_insert_with(|| (end, MapVacancy(Arc::new(AtomicBool::new(true)))))
            .1
            .clone()
    }

    pub fn tail(&self, va: u64) -> Result<(Arc<Mapping>, Span), Error> {
        query::tail(&self.rows, va)
    }

    pub fn resolve(
        &self,
        start: u64,
        len: u64,
        used: &mut platform::fast_hash::FastHashMap<u64, Arc<Mapping>>,
    ) -> Result<Vec<Span>, Error> {
        query::resolve(&self.rows, start, len, used)
    }
}
