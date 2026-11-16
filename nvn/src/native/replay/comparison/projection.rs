//! Resolve chronological overlays to disjoint flat owners, preserving every hole.
use super::*;
use std::collections::BTreeMap;

#[derive(Default)]
pub(in crate::native::replay) struct Projection {
    parts: BTreeMap<usize, Part>,
}

impl Projection {
    pub(in crate::native::replay) fn insert_shared(
        &mut self,
        range: Range<usize>,
        owner: &Arc<Vec<u8>>,
        offset: usize,
    ) -> Result<(), Error> {
        if range.start > range.end
            || offset
                .checked_add(range.len())
                .is_none_or(|end| end > owner.len())
        {
            return Err(Error::Argument);
        }
        self.insert_part(
            range,
            Part {
                start: 0,
                bytes: owner.clone(),
                offset,
                len: 0,
            },
        );
        Ok(())
    }

    pub(in crate::native::replay) fn insert(
        &mut self,
        range: Range<usize>,
        owner: &Comparison,
        offset: usize,
    ) -> Result<(), Error> {
        if range.start > range.end {
            return Err(Error::Argument);
        }
        let end = offset.checked_add(range.len()).ok_or(Error::Argument)?;
        owner.visit(offset..end, |relative, bytes, at, len| {
            self.insert_shared(
                range.start + relative..range.start + relative + len,
                bytes,
                at,
            )
        })
    }

    fn insert_part(&mut self, range: Range<usize>, mut part: Part) {
        if range.is_empty() {
            return;
        }
        let first = self
            .parts
            .range(..=range.start)
            .next_back()
            .filter(|(start, part)| **start + part.len > range.start)
            .map_or(range.start, |(&start, _)| start);
        let keys: Vec<_> = self
            .parts
            .range(first..range.end)
            .map(|(&start, _)| start)
            .collect();
        for start in keys {
            let old = self.parts.remove(&start).expect("projection interval");
            let end = start + old.len;
            if start < range.start {
                self.parts.insert(
                    start,
                    Part {
                        len: range.start - start,
                        ..old.clone()
                    },
                );
            }
            if end > range.end {
                self.parts.insert(
                    range.end,
                    Part {
                        start: range.end,
                        offset: old.offset + range.end - start,
                        len: end - range.end,
                        bytes: old.bytes,
                    },
                );
            }
        }
        part.start = range.start;
        part.len = range.len();
        self.parts.insert(range.start, part);
    }

    pub(in crate::native::replay) fn finish(self, base: Comparison) -> Result<Comparison, Error> {
        if self.parts.is_empty() {
            return Ok(base);
        }
        let mut result = Vec::new();
        let mut at = 0;
        for (start, part) in self.parts {
            if start < at || start + part.len > base.len() {
                return Err(Error::Argument);
            }
            add_base(&base, at..start, &mut result)?;
            at = start + part.len;
            append(&mut result, part);
        }
        add_base(&base, at..base.len(), &mut result)?;
        let value = Comparison::from_parts(base.len(), result);
        report(base.len());
        Ok(value)
    }
}

fn add_base(base: &Comparison, range: Range<usize>, out: &mut Vec<Part>) -> Result<(), Error> {
    base.visit(range, |_, bytes, offset, len| {
        append(
            out,
            Part {
                start: 0,
                bytes: bytes.clone(),
                offset,
                len,
            },
        );
        Ok(())
    })
}

fn report(bytes: usize) {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    static USES: AtomicU64 = AtomicU64::new(0);
    static BYTES: AtomicU64 = AtomicU64::new(0);
    BYTES.fetch_add(bytes as u64, Relaxed);
    let uses = USES.fetch_add(1, Relaxed) + 1;
    if uses.is_power_of_two() {
        eprintln!(
            "nvn: deferred transfer witnesses uses={uses} logical_bytes={} materialized_bytes={} compactions={}; flat source offsets and canonical holes retained, no comparison or ownership shortcut",
            BYTES.load(Relaxed),
            MATERIALIZED.load(Relaxed),
            COMPACTIONS.load(Relaxed)
        );
    }
}
