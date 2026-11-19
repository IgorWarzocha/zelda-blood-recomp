//! Fallback proofs inspect only gaps, retaining original physical coordinates.
use super::{Error, Interval};
use crate::native::virtual_pool::Span;

struct Projection {
    compact: Interval<u64>,
    original: u64,
}

pub(super) struct Gaps {
    pub spans: Vec<Span>,
    projection: Vec<Projection>,
    size: u64,
}

impl Gaps {
    pub(super) fn new(spans: &[Span], covered: &[Interval<u64>]) -> Result<Self, Error> {
        let mut gaps = Self {
            spans: Vec::new(),
            projection: Vec::new(),
            size: 0,
        };
        let mut base = 0u64;
        let mut first = 0;
        for &span in spans {
            let end = base.checked_add(span.size).ok_or(Error::Argument)?;
            while first < covered.len() && covered[first].end <= base {
                first += 1;
            }
            let mut at = base;
            for cut in covered[first..].iter().take_while(|cut| cut.start < end) {
                if at < cut.start {
                    gaps.push(span, base, at..cut.start.min(end))?;
                }
                at = at.max(cut.end).min(end);
            }
            if at < end {
                gaps.push(span, base, at..end)?;
            }
            base = end;
        }
        Ok(gaps)
    }

    fn push(&mut self, span: Span, base: u64, range: Interval<u64>) -> Result<(), Error> {
        let relative = range.start.checked_sub(base).ok_or(Error::Argument)?;
        let size = range.end.checked_sub(range.start).ok_or(Error::Argument)?;
        let end = self.size.checked_add(size).ok_or(Error::Argument)?;
        self.spans.push(Span {
            offset: span.offset.checked_add(relative).ok_or(Error::Argument)?,
            size,
            cpu_address: span
                .cpu_address
                .map(|address| address.checked_add(relative).ok_or(Error::Argument))
                .transpose()?,
            ..span
        });
        self.projection.push(Projection {
            compact: self.size..end,
            original: range.start,
        });
        self.size = end;
        Ok(())
    }

    pub(super) fn append_original(
        &self,
        ranges: &[Interval<u64>],
        output: &mut Vec<Interval<u64>>,
    ) -> Result<(), Error> {
        for range in ranges {
            self.project(range, |range, _| output.push(range))?;
        }
        Ok(())
    }

    pub(super) fn project(
        &self,
        range: &Interval<u64>,
        mut append: impl FnMut(Interval<u64>, u64),
    ) -> Result<(), Error> {
        if range.start > range.end || range.end > self.size {
            return Err(Error::Argument);
        }
        let first = self
            .projection
            .partition_point(|part| part.compact.end <= range.start);
        for part in self.projection[first..]
            .iter()
            .take_while(|part| part.compact.start < range.end)
        {
            let lo = range.start.max(part.compact.start);
            let hi = range.end.min(part.compact.end);
            if lo < hi {
                let start = part.original + (lo - part.compact.start);
                append(start..start + (hi - lo), lo - range.start);
            }
        }
        Ok(())
    }
}
