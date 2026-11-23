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
pub(super) struct Sources(BTreeMap<u64, residency::Intervals<Witness>>);

pub(super) type Updates = Vec<(u64, Range<u64>, Option<Arc<CpuSourceStamp>>)>;

impl Sources {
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
        if committed.is_none() && overlay.is_none() {
            return read(range, None);
        }
        let empty = residency::Intervals::default();
        let mut cursor = range.start;
        let mut result = Ok(());
        committed.unwrap_or(&empty).visible(
            overlay.unwrap_or(&empty),
            range.clone(),
            |span, witness| {
                if result.is_err() {
                    return;
                }
                if cursor < span.start {
                    result = read(cursor..span.start, None);
                }
                cursor = span.end;
                if result.is_ok() {
                    result = read(span, witness.0.as_ref());
                }
            },
        );
        result?;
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
        }
    }

    pub(super) fn retire(&mut self, pool: u64) {
        self.0.remove(&pool);
    }
}
