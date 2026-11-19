//! Guest VA is not a buffer identity. A compiled list holds exactly the mappings it consumed.
use crate::{Error, Pool, allocation::Span};
use std::{
    collections::BTreeMap,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub(crate) struct Mapping {
    live: AtomicBool,
    pub start: u64,
    end: u64,
    buffer: Span,
}
#[derive(Default)]
pub(crate) struct Maps {
    rows: BTreeMap<u64, Arc<Mapping>>,
    pub revision: u64,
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
        self.rows
            .remove(&base)
            .unwrap()
            .live
            .store(false, Ordering::Release);
        Ok(())
    }
    fn bump(&mut self) -> Result<(), Error> {
        self.revision = self
            .revision
            .checked_add(1)
            .ok_or(Error::Invalid("map revision exhausted"))?;
        Ok(())
    }
    pub fn current(&self, receipt: &Arc<Mapping>) -> bool {
        receipt.live.load(Ordering::Acquire)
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
