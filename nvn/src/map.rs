//! Guest VA is not a buffer identity. A compiled list holds exactly the mappings it consumed.
use crate::{Error, Pool, allocation::Span};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

pub(crate) struct Mapping {
    live: AtomicBool,
    pub start: u64,
    end: u64,
    buffer: Span,
}
/// Ownership established together with the affine device range. The common
/// single mapping doesn't allocate a collection.
pub(crate) enum Owners {
    One(Arc<Mapping>),
    Run(Vec<Arc<Mapping>>),
}

impl Owners {
    pub fn rows(&self) -> &[Arc<Mapping>] {
        match self {
            Self::One(row) => std::slice::from_ref(row),
            Self::Run(rows) => rows,
        }
    }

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
    pub(crate) fn current(&self) -> bool {
        self.live.load(Ordering::Acquire)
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

/// Observing a mapping generation grants no address lookup or mutation.
/// Removed owners become dead before their new generation is published.
#[derive(Clone, Default)]
pub(crate) struct Epoch(Arc<AtomicU64>);

impl Epoch {
    pub fn revision(&self) -> u64 {
        self.0.load(Ordering::Acquire)
    }
}

#[derive(Default)]
pub(crate) struct Maps {
    rows: BTreeMap<u64, Arc<Mapping>>,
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
impl Maps {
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
        // Installing into a proven hole cannot revoke an existing mapping receipt.
        if let Some((&lo, (hi, _))) = self.holes.range(..end).next_back()
            && *hi > start
        {
            self.remove_hole(lo);
        }
        self.rows.insert(
            start,
            Arc::new(Mapping {
                live: AtomicBool::new(true),
                start,
                end,
                buffer: Span {
                    buffer: pool.0.clone(),
                    offset,
                    len,
                },
            }),
        );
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
        self.rows
            .remove(&base)
            .unwrap()
            .live
            .store(false, Ordering::Release);
        self.epoch.0.store(self.revision, Ordering::Release);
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

    pub fn covered(
        &mut self,
        start: u64,
        len: u64,
        missing: &mut Vec<MapVacancy>,
    ) -> Result<Vec<Resident>, Error> {
        let end = start.checked_add(len).ok_or(Error::Address(start))?;
        let mut result = Vec::<Resident>::new();
        let mut at = start;
        while at < end {
            let previous = self.rows.range(..=at).next_back().map(|(_, m)| m);
            if let Some(row) = previous.filter(|r| at < r.end) {
                let until = end.min(row.end);
                let span = row.buffer.slice(at - row.start, until - at);
                if let Some(last) = result.last_mut()
                    && last.guest + last.span.len == at
                    && Arc::ptr_eq(&last.span.buffer, &span.buffer)
                    && last.span.offset + last.span.len == span.offset
                {
                    last.span.len += span.len;
                    last.owners.push(row.clone());
                } else {
                    result.push(Resident {
                        guest: at,
                        span,
                        owners: Owners::One(row.clone()),
                    });
                }
                at = until;
            } else {
                let lo = previous.map_or(0, |r| r.end);
                let hi = self
                    .rows
                    .range(at..)
                    .next()
                    .map_or(u64::MAX, |(&base, _)| base);
                let (_, proof) = self
                    .holes
                    .entry(lo)
                    .or_insert_with(|| (hi, MapVacancy(Arc::new(AtomicBool::new(true)))));
                missing.push(proof.clone());
                at = end.min(hi);
            }
        }
        Ok(result)
    }
    pub fn current(&self, receipt: &Arc<Mapping>) -> bool {
        receipt.current()
    }
    pub fn tail(&self, va: u64) -> Result<(Arc<Mapping>, Span), Error> {
        let row = self
            .rows
            .range(..=va)
            .next_back()
            .map(|(_, m)| m)
            .filter(|m| va < m.end)
            .ok_or(Error::Address(va))?;
        Ok((row.clone(), row.buffer.slice(va - row.start, row.end - va)))
    }
    pub fn resolve(
        &self,
        start: u64,
        len: u64,
        used: &mut BTreeMap<u64, Arc<Mapping>>,
    ) -> Result<Vec<Span>, Error> {
        let end = start.checked_add(len).ok_or(Error::Address(start))?;
        let mut from = start;
        let mut spans: Vec<Span> = Vec::new();
        while from < end {
            let (_, row) = self
                .rows
                .range(..=from)
                .next_back()
                .filter(|(_, r)| from < r.end)
                .ok_or(Error::Address(from))?;
            used.entry(row.start).or_insert_with(|| row.clone());
            let n = (end.min(row.end)) - from;
            let part = row.buffer.slice(from - row.start, n);
            if let Some(last) = spans.last_mut()
                && Arc::ptr_eq(&last.buffer, &part.buffer)
                && last.offset + last.len == part.offset
            {
                last.len += n;
            } else {
                spans.push(part);
            }
            from += n;
        }
        Ok(spans)
    }
}
