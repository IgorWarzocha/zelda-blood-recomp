//! A copy is a snapshot of its original source, even across virtual aliases.
//! Preserve only bytes that any destination can clobber, once per original
//! physical allocation. All other source slices can feed the final copy.
use super::{Buffer, CopyOrigin, Error, Recorder, Span};
use crate::hazards::Ranges;
use ash::vk::Handle;
use std::{collections::BTreeMap, ops::Range, sync::Arc};

type Owner = u64;
type Coverage = BTreeMap<Owner, (Arc<Buffer>, Ranges)>;
type Snapshot = BTreeMap<Owner, Vec<(Range<u64>, u64)>>;

fn owner(span: &Span) -> Owner {
    span.buffer.handle.as_raw()
}

fn hazardous(src: &[Span], dst: &[Span]) -> Coverage {
    let mut destinations = BTreeMap::<Owner, Ranges>::new();
    for span in dst {
        destinations
            .entry(owner(span))
            .or_default()
            .insert(span.offset, span.offset + span.len);
    }
    let mut selected = Coverage::new();
    for span in src {
        if let Some(writes) = destinations.get(&owner(span)) {
            writes.intersections(span.offset, span.offset + span.len, |start, end| {
                selected
                    .entry(owner(span))
                    .or_insert_with(|| (span.buffer.clone(), Ranges::default()))
                    .1
                    .insert(start, end);
            });
        }
    }
    selected
}

impl Recorder<'_> {
    pub(super) fn copy_overlapping(&mut self, src: &[Span], dst: &[Span]) -> Result<(), Error> {
        let coverage = hazardous(src, dst);
        let size = coverage
            .values()
            .try_fold(0u64, |sum, (_, ranges)| {
                ranges
                    .ranges()
                    .try_fold(sum, |sum, range| sum.checked_add(range.end - range.start))
            })
            .ok_or(Error::Invalid("overlapping copy snapshot size"))?;
        if size == 0 {
            return Err(Error::Invalid("missing overlapping copy source"));
        }
        let scratch = Span {
            buffer: Buffer::new(self.ctx, size, false)?,
            offset: 0,
            len: size,
        };
        let mut snapshot = Snapshot::new();
        let mut offset = 0;
        // Complete the original source snapshot before any destination write.
        // Duplicate source aliases share these unique physical byte ranges.
        for (owner, (buffer, ranges)) in coverage {
            let mut rows = Vec::new();
            for range in ranges.ranges() {
                let len = range.end - range.start;
                let source = Span {
                    buffer: buffer.clone(),
                    offset: range.start,
                    len,
                };
                let target = scratch.slice(offset, len);
                self.copy_spans(&[source], &[target], CopyOrigin::Guest);
                rows.push((range, offset));
                offset += len;
            }
            snapshot.insert(owner, rows);
        }
        debug_assert_eq!(offset, size);

        // Reconstruct the logical source stream without changing the order of
        // writes, including multiple destinations that alias each other.
        let mut pieces = Vec::with_capacity(src.len());
        for span in src {
            let mut cursor = span.offset;
            let end = cursor + span.len;
            if let Some(rows) = snapshot.get(&owner(span)) {
                let first = rows.partition_point(|(range, _)| range.end <= cursor);
                for (range, at) in &rows[first..] {
                    if range.start >= end {
                        break;
                    }
                    let start = cursor.max(range.start);
                    let stop = end.min(range.end);
                    if cursor < start {
                        pieces.push(span.slice(cursor - span.offset, start - cursor));
                    }
                    pieces.push(scratch.slice(*at + (start - range.start), stop - start));
                    cursor = stop;
                }
            }
            if cursor < end {
                pieces.push(span.slice(cursor - span.offset, end - cursor));
            }
        }
        self.copy_spans(&pieces, dst, CopyOrigin::Guest);
        Ok(())
    }
}
