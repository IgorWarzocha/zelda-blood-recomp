//! The original registration partition accounts only actual kernel-reached
//! pages. Source reuse and history can lend the same synchronous context.
use super::{Synchronous, native_watch};

impl Synchronous {
    pub(in crate::host) fn contains(&self, page: u64) -> bool {
        let next = self.ranges.partition_point(|&(lo, _)| lo <= page);
        next != 0 && page < self.ranges[next - 1].1
    }

    pub(super) fn covers(&self, lo: u64, hi: u64) -> bool {
        let next = self.ranges.partition_point(|&(start, _)| start <= lo);
        next != 0 && hi <= self.ranges[next - 1].1
    }

    pub(in crate::host) fn spans(&self, lo: u64, hi: u64) -> Spans<'_> {
        Spans::new(&self.ranges, lo, hi)
    }

    pub(super) fn promote(
        &mut self,
        async_fd: i32,
        sync_fd: i32,
        ranges: &[(u64, u64)],
    ) -> Vec<(u64, u64)> {
        debug_assert!(ranges.windows(2).all(|pair| pair[0].1 < pair[1].0));
        let mut promoted = Vec::new();
        for &(lo, hi) in ranges {
            if self.covers(lo, hi) {
                continue;
            }
            let gaps: Vec<_> = self.spans(lo, hi).filter(|&(_, _, sync)| !sync).collect();
            for (start, end, _) in gaps {
                native_watch::migrate(async_fd, sync_fd, start, end - start);
                promoted.push((start, end));
                self.promoted_bytes += end - start;
                self.insert_promoted(start, end);
                self.writable.remove(start, end);
            }
        }
        promoted
    }

    fn insert_promoted(&mut self, mut start: u64, mut end: u64) {
        let first = self.ranges.partition_point(|&(_, hi)| hi < start);
        let limit = self.ranges.partition_point(|&(lo, _)| lo <= end);
        if first < limit {
            start = start.min(self.ranges[first].0);
            end = end.max(self.ranges[limit - 1].1);
        }
        self.ranges.splice(first..limit, [(start, end)]);
    }

    pub(super) fn demote(&mut self, sync_fd: i32, async_fd: i32, start: u64, end: u64) {
        let first = self.ranges.partition_point(|&(_, hi)| hi <= start);
        let (lo, hi) = self.ranges[first];
        assert!(lo <= start && end <= hi);
        native_watch::migrate(sync_fd, async_fd, start, end - start);
        self.ranges.splice(
            first..first + 1,
            [(lo, start), (end, hi)].into_iter().filter(|&(a, b)| a < b),
        );
        self.writable.remove(start, end);
        self.dirty.remove(start, end);
        self.promoted_bytes -= end - start;
    }
}

// Borrow the original sorted synchronous registration without a projection Vec.
// The owner stays locked; this partition grants no CPU or GPU byte authority.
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
