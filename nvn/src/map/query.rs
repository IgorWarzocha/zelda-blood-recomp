//! Resolve once against admitted immutable rows. A positive span does not
//! require a visit to the live vacancy registry.
use super::{Error, Mapping, Owners, Resident, Rows, Span};
use std::{ops::Bound, sync::Arc};

#[derive(Default)]
pub(crate) enum Parts {
    #[default]
    Empty,
    One(Resident),
    Many(Vec<Resident>),
}

impl Parts {
    fn push(&mut self, row: &Arc<Mapping>, lo: u64, hi: u64) {
        let span = row.buffer.slice(lo - row.start, hi - lo);
        let last = match self {
            Self::Empty => None,
            Self::One(last) => Some(last),
            Self::Many(rows) => rows.last_mut(),
        };
        if let Some(last) = last
            && last.guest + last.span.len == lo
            && Arc::ptr_eq(&last.span.buffer, &span.buffer)
            && last.span.offset + last.span.len == span.offset
        {
            last.span.len += span.len;
            last.owners.push(row.clone());
            return;
        }
        let part = Resident {
            guest: lo,
            span,
            owners: Owners::One(row.clone()),
        };
        match self {
            Self::Empty => *self = Self::One(part),
            Self::One(_) => {
                let Self::One(first) = std::mem::take(self) else {
                    unreachable!()
                };
                *self = Self::Many(vec![first, part]);
            }
            Self::Many(rows) => rows.push(part),
        }
    }
}

pub(super) fn covered(
    rows: &Rows,
    start: u64,
    len: u64,
    mut vacancy: impl FnMut(u64, u64, u64) -> Result<(), Error>,
) -> Result<Parts, Error> {
    let mut parts = Parts::default();
    scan(rows, start, len, |part| match part {
        Segment::Mapped(row, lo, hi) => {
            parts.push(row, lo, hi);
            Ok(())
        }
        Segment::Vacant(at, lo, hi) => vacancy(at, lo, hi),
    })?;
    Ok(parts)
}

pub(super) fn required(rows: &Rows, start: u64, len: u64) -> Result<Resident, Error> {
    match covered(rows, start, len, |at, _, _| Err(Error::Address(at)))? {
        Parts::One(part) => Ok(part),
        _ => Err(Error::DiscontiguousBinding),
    }
}

pub(super) fn tail(rows: &Rows, va: u64) -> Result<(Arc<Mapping>, Span), Error> {
    let row = at_or_before(rows, va)
        .filter(|row| va < row.end)
        .ok_or(Error::Address(va))?;
    Ok((row.clone(), row.buffer.slice(va - row.start, row.end - va)))
}

fn at_or_before(rows: &Rows, va: u64) -> Option<&Arc<Mapping>> {
    rows.range(..=va).next_back().map(|(_, row)| row)
}

enum Segment<'a> {
    Mapped(&'a Arc<Mapping>, u64, u64),
    // First requested missing byte; then the full frozen vacancy boundary.
    Vacant(u64, u64, u64),
}

fn scan(
    rows: &Rows,
    start: u64,
    len: u64,
    mut visit: impl FnMut(Segment<'_>) -> Result<(), Error>,
) -> Result<(), Error> {
    let end = start.checked_add(len).ok_or(Error::Address(start))?;
    if len == 0 {
        return Ok(());
    }
    let previous = at_or_before(rows, start);
    let mut vacancy_start = previous.map_or(0, |row| row.end);
    let mut at = start;
    if let Some(row) = previous.filter(|row| start < row.end) {
        at = end.min(row.end);
        visit(Segment::Mapped(row, start, at))?;
        if at == end {
            return Ok(());
        }
    }
    for (_, row) in rows.range((Bound::Excluded(start), Bound::Unbounded)) {
        if at < row.start {
            visit(Segment::Vacant(at, vacancy_start, row.start))?;
            if row.start >= end {
                return Ok(());
            }
            at = row.start;
        }
        let stop = end.min(row.end);
        visit(Segment::Mapped(row, at, stop))?;
        at = stop;
        if at == end {
            return Ok(());
        }
        vacancy_start = row.end;
    }
    visit(Segment::Vacant(at, vacancy_start, u64::MAX))
}

pub(super) fn resolve(
    rows: &Rows,
    start: u64,
    len: u64,
    used: &mut platform::fast_hash::FastHashMap<u64, Arc<Mapping>>,
) -> Result<Vec<Span>, Error> {
    let mut spans: Vec<Span> = Vec::new();
    scan(rows, start, len, |part| {
        let (row, lo, hi) = match part {
            Segment::Mapped(row, lo, hi) => (row, lo, hi),
            Segment::Vacant(at, _, _) => return Err(Error::Address(at)),
        };
        used.entry(row.start).or_insert_with(|| row.clone());
        let part = row.buffer.slice(lo - row.start, hi - lo);
        if let Some(last) = spans.last_mut()
            && Arc::ptr_eq(&last.buffer, &part.buffer)
            && last.offset + last.len == part.offset
        {
            last.len += part.len;
        } else {
            spans.push(part);
        }
        Ok(())
    })?;
    Ok(spans)
}
