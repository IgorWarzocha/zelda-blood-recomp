//! Merge ordered immutable witness layers while preserving every canonical hole.
use super::*;

#[derive(Default)]
pub(in crate::native::replay) struct Projection {
    parts: Vec<Part>,
    layer: Vec<Part>,
}

impl Projection {
    /// Each caller-owned layer is sorted and disjoint. A later layer replaces
    /// only its exact intervals; it never grants authority to intervening holes.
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
            || self
                .layer
                .last()
                .is_some_and(|last| last.start + last.len > range.start)
        {
            return Err(Error::Argument.context("unordered comparison witness layer"));
        }
        if !range.is_empty() {
            push(
                &mut self.layer,
                Part {
                    start: range.start,
                    bytes: owner.clone(),
                    offset,
                    len: range.len(),
                },
            );
        }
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

    /// Complete one immutable layer with one linear sweep. Baseline pages,
    /// image-producer seeds and queued CPU copies are distinct ordered layers.
    /// No per-page tree search/removal or recursive source history is needed.
    pub(in crate::native::replay) fn next_layer(&mut self) {
        if self.layer.is_empty() {
            return;
        }
        if self.parts.is_empty() {
            self.parts = std::mem::take(&mut self.layer);
            return;
        }
        let mut result = Vec::with_capacity(self.parts.len() + self.layer.len());
        let mut old = std::mem::take(&mut self.parts).into_iter();
        let mut current = old.next();
        for overlay in std::mem::take(&mut self.layer) {
            let end = overlay.start + overlay.len;
            while current
                .as_ref()
                .is_some_and(|part| part.start + part.len <= overlay.start)
            {
                push(&mut result, current.take().unwrap());
                current = old.next();
            }
            if let Some(part) = current.as_mut()
                && part.start < overlay.start
            {
                let prefix = overlay.start - part.start;
                push(
                    &mut result,
                    Part {
                        len: prefix,
                        ..part.clone()
                    },
                );
                part.start += prefix;
                part.offset += prefix;
                part.len -= prefix;
            }
            while let Some(part) = current.as_mut() {
                if part.start >= end {
                    break;
                }
                if part.start + part.len > end {
                    let overwritten = end - part.start;
                    part.start = end;
                    part.offset += overwritten;
                    part.len -= overwritten;
                    break;
                }
                current = old.next();
            }
            push(&mut result, overlay);
        }
        for part in current.into_iter().chain(old) {
            push(&mut result, part);
        }
        self.parts = result;
    }

    pub(in crate::native::replay) fn finish(
        mut self,
        base: Comparison,
    ) -> Result<Comparison, Error> {
        self.next_layer();
        if self.parts.is_empty() {
            return Ok(base);
        }
        let mut result = Vec::with_capacity(self.parts.len());
        let mut at = 0;
        for part in self.parts {
            if part.start < at || part.start + part.len > base.len() {
                return Err(Error::Argument);
            }
            add_base(&base, at..part.start, &mut result)?;
            at = part.start + part.len;
            append(&mut result, part);
        }
        add_base(&base, at..base.len(), &mut result)?;
        let value = Comparison::from_parts(base.len(), result);
        report(base.len());
        Ok(value)
    }
}

// Layer coordinates retain holes. The final Comparison append packs a fully
// covered value only after the original canonical base fills those holes.
fn push(parts: &mut Vec<Part>, part: Part) {
    if let Some(last) = parts.last_mut()
        && last.start + last.len == part.start
        && Arc::ptr_eq(&last.bytes, &part.bytes)
        && last.offset + last.len == part.offset
    {
        last.len += part.len;
    } else {
        parts.push(part);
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
