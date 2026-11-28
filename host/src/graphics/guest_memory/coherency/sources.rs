//! Source proof intervals follow exact CPU seed lineage, independently of
//! CPU authority and pending/accepted GPU writes.
use super::*;

#[derive(Clone)]
struct Witness(Option<Arc<CpuSourceStamp>>);

impl PartialEq for Witness {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }
}

#[derive(Default)]
struct FastHash(u64);

impl std::hash::Hasher for FastHash {
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }
    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.0 = (self.0 ^ i).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
    #[inline]
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }
}

#[derive(Default)]
pub(super) struct Sources(
    std::collections::HashMap<u64, residency::Intervals<Witness>, std::hash::BuildHasherDefault<FastHash>>,
);

pub(super) type Updates = Vec<(u64, Range<u64>, Option<Arc<CpuSourceStamp>>)>;

impl Sources {
    pub(super) fn exact_seed<'a>(
        &'a self,
        pending: &'a Self,
        pool: u64,
        range: &Range<u64>,
    ) -> Option<&'a CpuSourceStamp> {
        // Even an unstamped pending update shadows the accepted witness.
        if let Some(overlay) = pending.0.get(&pool)
            && let Some((hit, witness)) = overlay.overlaps(range.clone()).next()
        {
            return (hit == *range).then_some(witness.0.as_deref()).flatten();
        }
        self.0
            .get(&pool)?
            .overlaps(range.clone())
            .next()
            .filter(|(hit, _)| hit == range)
            .and_then(|(_, witness)| witness.0.as_deref())
    }

    pub(super) fn visit(
        &self,
        pending: Option<&Self>,
        pool: u64,
        range: Range<u64>,
        mut read: impl FnMut(Range<u64>, Option<&Arc<CpuSourceStamp>>) -> Result<(), BootFault>,
    ) -> Result<(), BootFault> {
        if range.is_empty() {
            return Ok(());
        }
        let (committed, overlay) = (self.0.get(&pool), pending.and_then(|p| p.0.get(&pool)));
        let mut cursor = range.start;
        let mut visit = |span: Range<u64>, witness: &Witness| {
            if cursor < span.start {
                read(cursor..span.start, None)?;
            }
            cursor = span.end;
            read(span, witness.0.as_ref())
        };
        match (committed, overlay) {
            (Some(committed), Some(overlay)) => committed.try_visible(overlay, &range, visit)?,
            (Some(plane), None) | (None, Some(plane)) => {
                for (span, witness) in plane.overlaps(range.clone()) {
                    visit(span, witness)?;
                }
            }
            (None, None) => return read(range, None),
        }
        if cursor < range.end {
            read(cursor..range.end, None)?;
        }
        Ok(())
    }

    pub(super) fn stage(&mut self, updates: Updates) {
        for (pool, range, stamp) in updates {
            self.0.entry(pool).or_default().set(range, Witness(stamp));
        }
    }

    pub(super) fn commit(&mut self, pending: Self) {
        for (pool, updates) in pending.0 {
            let rows = self.0.entry(pool).or_default();
            for (range, witness) in updates.into_ranges() {
                if witness.0.is_some() {
                    rows.set(range, witness);
                } else {
                    // A successfully copied untracked span shadows the old
                    // witness during the cut, but owns no proof afterward.
                    rows.remove(range);
                }
            }
            if !rows.any() {
                self.0.remove(&pool);
            }
        }
    }

    pub(super) fn retire(&mut self, pool: u64) {
        self.0.remove(&pool);
    }
}
