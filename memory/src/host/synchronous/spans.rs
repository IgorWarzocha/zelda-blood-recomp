//! Borrow the original sorted synchronous registration without a projection Vec.
//! The owner stays locked; this partition grants no CPU or GPU byte authority.
pub(in crate::host) struct Spans<'a> {
    ranges: &'a [(u64, u64)],
    at: u64,
    end: u64,
}

impl<'a> Spans<'a> {
    pub(super) fn new(ranges: &'a [(u64, u64)], start: u64, end: u64) -> Self {
        let first = if start < end {
            ranges.partition_point(|&(_, hi)| hi <= start)
        } else {
            ranges.len()
        };
        Self {
            ranges: &ranges[first..],
            at: start,
            end,
        }
    }
}

impl Iterator for Spans<'_> {
    type Item = (u64, u64, bool);

    fn next(&mut self) -> Option<Self::Item> {
        if self.at >= self.end {
            return None;
        }
        let start = self.at;
        if let Some(&(lo, hi)) = self.ranges.first().filter(|&&(lo, _)| lo < self.end) {
            if start < lo {
                self.at = lo;
                return Some((start, lo, false));
            }
            self.at = hi.min(self.end);
            self.ranges = &self.ranges[1..];
            Some((start, self.at, true))
        } else {
            self.at = self.end;
            Some((start, self.end, false))
        }
    }
}
