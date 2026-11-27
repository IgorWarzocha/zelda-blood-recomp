//! Adaptive source receipts own only live kernel watch allocation. The
//! ordinary generation owner can still require specific synchronous pages.
use super::{PAGE_SIZE, Synchronous};
use std::{
    cell::Cell,
    collections::BTreeMap,
    ops::Range,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

const MAX_SCOPES: usize = 32;

#[derive(Default)]
pub(super) struct Watched(BTreeMap<u64, Activity>);

struct Activity {
    end: u64,
    witness: Weak<AtomicBool>,
    expiry_reported: Cell<bool>,
    write_faults: u64,
    write_fault_ns: u128,
    reprotected_pages: u64,
    reprotect_ns: u128,
}

impl Watched {
    fn containing(&self, page: u64) -> Option<u64> {
        let (&start, scope) = self.0.range(..=page).next_back()?;
        (page < scope.end).then_some(start)
    }

    pub(super) fn for_protection(&self, start: u64, end: u64) -> Option<Instant> {
        (!self.0.is_empty()
            && self
                .0
                .range(..end)
                .next_back()
                .is_some_and(|(_, s)| s.end > start))
        .then(Instant::now)
    }

    pub(super) fn reprotected(&mut self, start: u64, end: u64, time: Option<Instant>) {
        if let Some(time) = time {
            let elapsed = time.elapsed().as_nanos();
            for (&begin, scope) in self
                .0
                .range_mut(..end)
                .rev()
                .take_while(|(_, s)| s.end > start)
            {
                scope.reprotected_pages += (scope.end.min(end) - begin.max(start)) / PAGE_SIZE;
                scope.reprotect_ns += elapsed;
            }
        }
    }
}

impl Synchronous {
    pub(in crate::host) fn promote_source(
        &mut self,
        async_fd: i32,
        sync_fd: i32,
        range: Range<u64>,
        witness: &Arc<AtomicBool>,
    ) -> bool {
        let bytes = range.end - range.start;
        if self.source_reuse.0.len() >= MAX_SCOPES
            || bytes > crate::CPU_SYNC_WATCH_BUDGET_BYTES.saturating_sub(self.promoted_bytes)
            || self.spans(range.start, range.end).any(|(_, _, sync)| sync)
        {
            return false;
        }
        self.promote(async_fd, sync_fd, &[(range.start, range.end)]);
        self.source_reuse.0.insert(
            range.start,
            Activity {
                end: range.end,
                witness: Arc::downgrade(witness),
                expiry_reported: Cell::new(false),
                write_faults: 0,
                write_fault_ns: 0,
                reprotected_pages: 0,
                reprotect_ns: 0,
            },
        );
        true
    }

    pub(in crate::host) fn source_demotions(
        &mut self,
        range: &Range<u64>,
        witness: &Arc<AtomicBool>,
    ) -> Option<Vec<(u64, u64)>> {
        let scope = self.source_reuse.0.get(&range.start)?;
        if scope.end != range.end || !scope.witness.ptr_eq(&Arc::downgrade(witness)) {
            return None;
        }
        let gaps = self.prepared.gaps(range.start, range.end);
        if gaps
            .iter()
            .any(|&(a, b)| !self.generations.intersections(a, b).is_empty())
        {
            return None;
        }
        Some(gaps)
    }

    pub(in crate::host) fn release_source(
        &mut self,
        async_fd: i32,
        sync_fd: i32,
        range: Range<u64>,
        gaps: &[(u64, u64)],
    ) -> u64 {
        let started = Instant::now();
        for &(start, end) in gaps {
            self.invalidate_source_receipts_for(start, end, "watch-demotion");
            self.demote(sync_fd, async_fd, start, end);
        }
        let scope = self
            .source_reuse
            .0
            .remove(&range.start)
            .expect("original adaptive watch");
        let bytes = gaps.iter().map(|&(a, b)| b - a).sum::<u64>();
        let cost = started.elapsed().as_nanos() + scope.write_fault_ns + scope.reprotect_ns;
        report("released", range.start, scope, bytes, self.promoted_bytes);
        cost.min(u64::MAX as u128) as u64
    }

    pub(super) fn note_source_expired(&self, start: u64, end: u64, reason: &'static str) {
        for (&lo, scope) in self
            .source_reuse
            .0
            .range(..end)
            .rev()
            .take_while(|(_, s)| s.end > start)
        {
            if !scope.expiry_reported.get()
                && scope
                    .witness
                    .upgrade()
                    .is_some_and(|valid| !valid.load(Ordering::Acquire))
            {
                scope.expiry_reported.set(true);
                eprintln!(
                    "memory: adaptive source invalidated source={lo:#x}..{:#x} reason={reason} trigger={start:#x}..{end:#x}",
                    scope.end
                );
            }
        }
    }

    pub(in crate::host) fn source_fault_start(&self, page: u64) -> Option<(u64, Instant)> {
        self.source_reuse
            .containing(page)
            .map(|scope| (scope, Instant::now()))
    }

    pub(in crate::host) fn note_source_fault(
        &mut self,
        (start, started): (u64, Instant),
        page: u64,
        offset: u16,
        tid: u32,
    ) {
        let scope = self
            .source_reuse
            .0
            .get_mut(&start)
            .expect("original timed watch scope");
        scope.write_faults += 1;
        scope.write_fault_ns += started.elapsed().as_nanos();
        if scope.write_faults == 1 {
            eprintln!(
                "memory: adaptive source first-native-write source={start:#x}..{:#x} page={page:#x} offset={offset} tid={tid}",
                scope.end
            );
        }
    }

    pub(in crate::host) fn report_sources(&mut self) {
        for (start, scope) in std::mem::take(&mut self.source_reuse.0) {
            report("shutdown", start, scope, 0, self.promoted_bytes);
        }
    }
}

fn report(result: &str, start: u64, scope: Activity, released: u64, promoted: u64) {
    eprintln!(
        "memory: adaptive source {result} source={start:#x}..{:#x} released_bytes={released} synchronous_bytes={promoted} native_write_faults={} fault_service_ns={} reprotected_pages={} reprotect_ns={}",
        scope.end,
        scope.write_faults,
        scope.write_fault_ns,
        scope.reprotected_pages,
        scope.reprotect_ns
    );
}
