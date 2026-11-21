//! Address resolution borrows an immutable row owner and its original mappings.
use super::{Error, Mapping, Owners, Resident, Rows, Span};
use std::{collections::BTreeMap, sync::Arc};

pub(super) fn covered(
    rows: &Rows,
    start: u64,
    len: u64,
    mut vacancy: impl FnMut(u64, u64),
) -> Result<Vec<Resident>, Error> {
    let end = start.checked_add(len).ok_or(Error::Address(start))?;
    let mut result = Vec::<Resident>::new();
    let mut at = start;
    while at < end {
        let previous = rows.range(..=at).next_back().map(|(_, row)| row);
        if let Some(row) = previous.filter(|row| at < row.end) {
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
            let lo = previous.map_or(0, |row| row.end);
            let hi = rows.range(at..).next().map_or(u64::MAX, |(&base, _)| base);
            vacancy(lo, hi);
            at = end.min(hi);
        }
    }
    Ok(result)
}

pub(super) fn tail(rows: &Rows, va: u64) -> Result<(Arc<Mapping>, Span), Error> {
    let row = rows
        .range(..=va)
        .next_back()
        .map(|(_, row)| row)
        .filter(|row| va < row.end)
        .ok_or(Error::Address(va))?;
    Ok((row.clone(), row.buffer.slice(va - row.start, row.end - va)))
}

pub(super) fn resolve(
    rows: &Rows,
    start: u64,
    len: u64,
    used: &mut BTreeMap<u64, Arc<Mapping>>,
) -> Result<Vec<Span>, Error> {
    let end = start.checked_add(len).ok_or(Error::Address(start))?;
    let mut from = start;
    let mut spans: Vec<Span> = Vec::new();
    while from < end {
        let (_, row) = rows
            .range(..=from)
            .next_back()
            .filter(|(_, row)| from < row.end)
            .ok_or(Error::Address(from))?;
        used.entry(row.start).or_insert_with(|| row.clone());
        let n = end.min(row.end) - from;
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
