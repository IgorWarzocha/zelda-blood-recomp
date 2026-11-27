//! The original registration partition accounts only actual kernel-reached
//! pages. Source reuse and history can lend the same synchronous context.
use super::{Synchronous, native_watch};

impl Synchronous {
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
