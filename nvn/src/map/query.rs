//! Resolve once against admitted immutable rows via Blood's flat sorted interval
//! lookup (`blood/map_index`), eliminating `BTreeMap` pointer chasing on hot paths.
use super::{Error, Mapping, Owners, Resident, Rows, Span};
use blood_ffi::map_index as zb;
use std::sync::Arc;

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
    if len == 0 {
        return Ok(Parts::Empty);
    }
    let mut stack = [zb::Segment::default(); 16];
    let mut heap: Vec<zb::Segment>;
    let segs: &[zb::Segment] = {
        let rc = zb::scan_covered(&rows.flat, start, len, &mut stack);
        if rc == zb::ERR_OVERFLOW {
            return Err(Error::Address(start));
        } else if rc >= 0 {
            &stack[..rc as usize]
        } else {
            let mut cap = 64usize;
            loop {
                heap = vec![zb::Segment::default(); cap];
                let rc2 = zb::scan_covered(&rows.flat, start, len, &mut heap);
                if rc2 == zb::ERR_OVERFLOW {
                    return Err(Error::Address(start));
                } else if rc2 >= 0 {
                    heap.truncate(rc2 as usize);
                    break;
                }
                cap *= 2;
            }
            &heap
        }
    };
    let mut parts = Parts::default();
    let mut prev_end = 0u64;
    for seg in segs {
        if seg.is_vacant != 0 {
            vacancy(seg.lo, prev_end, seg.hi)?;
        } else {
            let row = &rows.owners[seg.owner_idx as usize];
            parts.push(row, seg.lo, seg.hi);
            prev_end = row.end;
        }
    }
    Ok(parts)
}

use std::cell::Cell;

thread_local! {
    // 8-slot MRU keyed by immutable `Rows::id` so hot `nvn-prep-*` hits cycling
    // across active pools skip both binary search and the Blood C-ABI prologue.
    static MRU: Cell<[(u64, u32); 8]> = const { Cell::new([(0, 0); 8]) };
}

#[inline]
fn mru_hit(rows: &Rows, start: u64, end: u64) -> Option<usize> {
    let mut entries = MRU.get();
    let id = rows.id;
    let flat = rows.flat.as_slice();
    for i in 0..8 {
        let (rid, idx) = entries[i];
        if rid == id
            && let Some(r) = flat.get(idx as usize)
            && r.start <= start
            && end <= r.end
        {
            if i != 0 {
                let hit = entries[i];
                for j in (1..=i).rev() {
                    entries[j] = entries[j - 1];
                }
                entries[0] = hit;
                MRU.set(entries);
            }
            return Some(idx as usize);
        }
    }
    None
}

#[inline]
fn mru_put(rows_id: u64, idx: usize) {
    let e = MRU.get();
    MRU.set([
        (rows_id, idx as u32),
        e[0],
        e[1],
        e[2],
        e[3],
        e[4],
        e[5],
        e[6],
    ]);
}

pub(super) fn required(rows: &Rows, start: u64, len: u64) -> Result<Resident, Error> {
    if len != 0
        && let Some(end) = start.checked_add(len)
        && let Some(idx) = mru_hit(rows, start, end)
    {
        let row = &rows.owners[rows.flat[idx].owner_idx as usize];
        return Ok(Resident {
            guest: start,
            span: row.buffer.slice(start - row.start, len),
            owners: Owners::One(row.clone()),
        });
    }
    // Fast single-mapping path: one Blood binary search, zero segment scan.
    if let Ok(Some(idx)) = zb::find_covering_span(&rows.flat, start, len) {
        mru_put(rows.id, idx);
        let row = &rows.owners[rows.flat[idx].owner_idx as usize];
        return Ok(Resident {
            guest: start,
            span: row.buffer.slice(start - row.start, len),
            owners: Owners::One(row.clone()),
        });
    }
    match covered(rows, start, len, |at, _, _| Err(Error::Address(at)))? {
        Parts::One(part) => Ok(part),
        _ => Err(Error::DiscontiguousBinding),
    }
}

pub(super) fn tail(rows: &Rows, va: u64) -> Result<(Arc<Mapping>, Span), Error> {
    if let Some(end) = va.checked_add(1)
        && let Some(idx) = mru_hit(rows, va, end)
    {
        let row = &rows.owners[rows.flat[idx].owner_idx as usize];
        return Ok((row.clone(), row.buffer.slice(va - row.start, row.end - va)));
    }
    let idx = zb::find_covering(&rows.flat, va).ok_or(Error::Address(va))?;
    mru_put(rows.id, idx);
    let row = &rows.owners[rows.flat[idx].owner_idx as usize];
    Ok((row.clone(), row.buffer.slice(va - row.start, row.end - va)))
}
