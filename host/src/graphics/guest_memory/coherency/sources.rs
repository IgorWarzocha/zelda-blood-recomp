//! Source proof intervals follow exact CPU seed lineage, independently of
//! CPU authority and pending/accepted GPU writes.
use super::*;
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) struct Witness {
    pub(super) stamp: Option<Arc<CpuSourceStamp>>,
    pub(super) verified_native: AtomicU64,
    pub(super) verified_canonical: AtomicU64,
}

impl Witness {
    fn new(stamp: Option<Arc<CpuSourceStamp>>) -> Self {
        let (native, canonical) = stamp
            .as_deref()
            .map_or((0, 0), CpuSourceStamp::verified_clocks);
        Self {
            stamp,
            verified_native: AtomicU64::new(native),
            verified_canonical: AtomicU64::new(canonical),
        }
    }
}

impl Clone for Witness {
    fn clone(&self) -> Self {
        Self {
            stamp: self.stamp.clone(),
            verified_native: AtomicU64::new(self.verified_native.load(Ordering::Relaxed)),
            verified_canonical: AtomicU64::new(self.verified_canonical.load(Ordering::Relaxed)),
        }
    }
}

impl PartialEq for Witness {
    fn eq(&self, other: &Self) -> bool {
        match (&self.stamp, &other.stamp) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }
}

#[derive(Default)]
pub(super) struct Sources(platform::fast_hash::FastHashMap<u64, residency::Intervals<Witness>>);

pub(super) type Updates = Vec<(u64, Range<u64>, Option<Arc<CpuSourceStamp>>)>;

#[derive(Clone, Copy)]
pub(super) struct PoolPlanes<'a> {
    committed: Option<&'a residency::Intervals<Witness>>,
    overlay: Option<&'a residency::Intervals<Witness>>,
}

impl<'a> PoolPlanes<'a> {
    pub(super) fn exact_seed(self, range: &Range<u64>) -> Option<&'a CpuSourceStamp> {
        // Even an unstamped pending update shadows the accepted witness.
        if let Some(overlay) = self.overlay {
            if let Some((_, witness)) = overlay.at_covering(range) {
                return witness.stamp.as_deref();
            }
            if overlay.any_overlap(range.clone()) {
                return None;
            }
        }
        self.committed?
            .at_covering(range)
            .and_then(|(_, witness)| witness.stamp.as_deref())
    }

    pub(super) fn visit(
        self,
        range: Range<u64>,
        mut read: impl FnMut(Range<u64>, Option<(&Witness, bool)>) -> Result<(), BootFault>,
    ) -> Result<(), BootFault> {
        if range.is_empty() {
            return Ok(());
        }
        match (self.committed, self.overlay) {
            (None, None) => return read(range, None),
            (Some(committed), Some(overlay)) => {
                if let Some((stored, witness)) = overlay.at_covering(&range) {
                    let whole = stored == range;
                    return read(range, Some((witness, whole)));
                }
                if !overlay.any_overlap(range.clone()) {
                    if let Some((stored, witness)) = committed.at_covering(&range) {
                        let whole = stored == range;
                        return read(range, Some((witness, whole)));
                    }
                    return Self::visit_single(committed, range, read);
                }
                let mut cursor = range.start;
                committed.try_visible(overlay, &range, |span, witness| {
                    if cursor < span.start {
                        read(cursor..span.start, None)?;
                    }
                    cursor = span.end;
                    read(span, Some((witness, false)))
                })?;
                if cursor < range.end {
                    read(cursor..range.end, None)?;
                }
                Ok(())
            }
            (Some(plane), None) | (None, Some(plane)) => {
                if let Some((stored, witness)) = plane.at_covering(&range) {
                    let whole = stored == range;
                    return read(range, Some((witness, whole)));
                }
                Self::visit_single(plane, range, read)
            }
        }
    }

    fn visit_single(
        plane: &residency::Intervals<Witness>,
        range: Range<u64>,
        mut read: impl FnMut(Range<u64>, Option<(&Witness, bool)>) -> Result<(), BootFault>,
    ) -> Result<(), BootFault> {
        let mut cursor = range.start;
        for (stored, witness) in plane.overlaps_raw(range.clone()) {
            let span = stored.start.max(range.start)..stored.end.min(range.end);
            if cursor < span.start {
                read(cursor..span.start, None)?;
            }
            cursor = span.end;
            let whole = span == stored;
            read(span, Some((witness, whole)))?;
        }
        if cursor < range.end {
            read(cursor..range.end, None)?;
        }
        Ok(())
    }
}

impl Sources {
    pub(super) fn planes<'a>(&'a self, pending: Option<&'a Self>, pool: u64) -> PoolPlanes<'a> {
        PoolPlanes {
            committed: self.0.get(&pool),
            overlay: pending.and_then(|p| p.0.get(&pool)),
        }
    }

    pub(super) fn stage(&mut self, updates: Updates) {
        for (pool, range, stamp) in updates {
            self.0
                .entry(pool)
                .or_default()
                .set(range, Witness::new(stamp));
        }
    }

    pub(super) fn commit(&mut self, pending: Self) {
        for (pool, updates) in pending.0 {
            let rows = self.0.entry(pool).or_default();
            // A successfully copied untracked span shadows the old witness
            // during the cut, but owns no proof afterward.
            rows.merge_overlay(updates, |witness| witness.stamp.is_some());
            if !rows.any() {
                self.0.remove(&pool);
            }
        }
    }

    pub(super) fn retire(&mut self, pool: u64) {
        self.0.remove(&pool);
    }
}
