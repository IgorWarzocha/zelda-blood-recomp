//! An original affine mapping span lends contained geometry with every owner.
//! Its insertion receipt proves membership in an admitted map cut.
use super::{Epoch, Mapping, Owners};
use crate::{PhysicalSlice, Preparation};
use std::sync::Arc;

/// Geometry of original adjacent mapping incarnations. This grants no
/// current-byte, alias, CPU visibility or completion authority.
#[derive(Clone)]
pub struct BindingSpan(Geometry);

#[derive(Clone)]
enum Geometry {
    Row(Arc<Mapping>),
    Run(Arc<Run>),
}

struct Run {
    slice: PhysicalSlice,
    start: u64,
    owner: Epoch,
    inserted: u64,
}

impl BindingSpan {
    pub(crate) fn new(slice: &PhysicalSlice, rows: &[Arc<Mapping>]) -> Option<Self> {
        let first = rows.first()?;
        if rows.len() == 1 {
            return Some(Self(Geometry::Row(first.clone())));
        }
        let last = rows.last()?;
        // The original coverage owner established adjacency and identical
        // physical backing. Preserve its full owner set when widening to the
        // original rows' bounds or narrowing a later requested interval.
        let mut slice = slice.clone();
        slice.span = first.buffer.clone();
        slice.span.len = last.end.checked_sub(first.start)?;
        Some(Self(Geometry::Run(Arc::new(Run {
            slice,
            start: first.start,
            owner: first.owner.clone(),
            inserted: rows.iter().map(|row| row.inserted).max()?,
        }))))
    }

    pub fn start(&self) -> u64 {
        match &self.0 {
            Geometry::Row(row) => row.start,
            Geometry::Run(run) => run.start,
        }
    }

    pub fn end(&self) -> u64 {
        match &self.0 {
            Geometry::Row(row) => row.end,
            Geometry::Run(run) => run.start + run.slice.size(),
        }
    }

    /// Same original mapping tree and device, present by the consumer's cut,
    /// and never revoked. Unrelated insertions and removals do not reopen it.
    pub fn current(&self, device: &Preparation) -> bool {
        match &self.0 {
            Geometry::Row(row) => {
                Arc::ptr_eq(&row.owner.0, &device.1.epoch.0)
                    && Arc::ptr_eq(&row.buffer.buffer.ctx, device.context())
                    && row.inserted <= device.mapping_cut().1
                    && row.current()
            }
            Geometry::Run(run) => {
                Arc::ptr_eq(&run.owner.0, &device.1.epoch.0)
                    && Arc::ptr_eq(&run.slice.span.buffer.ctx, device.context())
                    && run.inserted <= device.mapping_cut().1
                    && run.slice.mappings_current()
            }
        }
    }

    /// Return the resolved physical device address for `[guest, guest + size)`
    /// without cloning mapping owners or constructing a `PhysicalSlice`.
    pub fn address(&self, device: &Preparation, guest: u64, size: u64) -> Option<u64> {
        if size == 0
            || guest < self.start()
            || guest.checked_add(size)? > self.end()
            || !self.current(device)
        {
            return None;
        }
        Some(match &self.0 {
            Geometry::Row(row) => {
                row.buffer.buffer.address + row.buffer.offset + (guest - row.start)
            }
            Geometry::Run(run) => {
                run.slice.span.buffer.address + run.slice.span.offset + (guest - run.start)
            }
        })
    }

    /// A fresh requested interval borrows the original affine backing span.
    /// Refusal is not a fault: callers retain their original coverage path.
    pub fn bind(&self, device: &Preparation, guest: u64, size: u64) -> Option<PhysicalSlice> {
        if size == 0
            || guest < self.start()
            || guest.checked_add(size)? > self.end()
            || !self.current(device)
        {
            return None;
        }
        match &self.0 {
            Geometry::Row(row) => Some(PhysicalSlice::bound(
                row.buffer.slice(guest - row.start, size),
                Owners::One(row.clone()),
            )),
            Geometry::Run(run) => run.slice.slice(guest - run.start, size).ok(),
        }
    }

    pub(crate) fn resolve_span_ref(
        &self,
        device: &Preparation,
        guest: u64,
        size: u64,
    ) -> Option<(&Arc<crate::allocation::Buffer>, u64)> {
        if size == 0
            || guest < self.start()
            || guest.checked_add(size)? > self.end()
            || !self.current(device)
        {
            return None;
        }
        Some(match &self.0 {
            Geometry::Row(row) => (&row.buffer.buffer, row.buffer.offset + (guest - row.start)),
            Geometry::Run(run) => {
                (&run.slice.span.buffer, run.slice.span.offset + (guest - run.start))
            }
        })
    }
}
