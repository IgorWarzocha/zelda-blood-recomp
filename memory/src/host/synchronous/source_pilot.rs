//! The pilot pays for one exact, previously asynchronous registration.
//! It retains no CPU pages and shares the broker's first-write subscribers.
use super::Synchronous;
use crate::PAGE_SIZE;
use std::{
    cell::Cell,
    io,
    ops::Range,
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

pub(super) struct Activity {
    range: Range<u64>,
    aggregate_promoted: u64,
    write_faults: u64,
    write_fault_ns: u128,
    reprotect_calls: u64,
    reprotected_pages: u64,
    reprotect_ns: u128,
    witness: Weak<AtomicBool>,
    expiry_reported: Cell<bool>,
}

impl Activity {
    pub(super) fn protection(&mut self, lo: u64, hi: u64) -> Option<(&mut Self, u64, Instant)> {
        let pages = hi
            .min(self.range.end)
            .saturating_sub(lo.max(self.range.start))
            / PAGE_SIZE;
        (pages != 0).then(|| (self, pages, Instant::now()))
    }

    pub(super) fn reprotected(&mut self, pages: u64, started: Instant) {
        self.reprotect_calls += 1;
        self.reprotected_pages += pages;
        self.reprotect_ns += started.elapsed().as_nanos();
    }
}

impl Synchronous {
    pub(in crate::host) fn promote_source_pilot(
        &mut self,
        async_fd: i32,
        sync_fd: i32,
        range: Range<u64>,
        limit: u64,
    ) -> io::Result<bool> {
        let bytes = range.end - range.start;
        if self.source_pilot.is_some()
            || bytes > limit
            || self.promoted_bytes.saturating_add(bytes) > crate::CPU_SYNC_WATCH_BUDGET_BYTES
            || self.spans(range.start, range.end).any(|(_, _, sync)| sync)
        {
            return Ok(false);
        }
        self.promote(async_fd, sync_fd, &[(range.start, range.end)])?;
        self.source_pilot = Some(Activity {
            range,
            aggregate_promoted: self.promoted_bytes,
            write_faults: 0,
            write_fault_ns: 0,
            reprotect_calls: 0,
            reprotected_pages: 0,
            reprotect_ns: 0,
            witness: Weak::new(),
            expiry_reported: Cell::new(false),
        });
        Ok(true)
    }

    pub(in crate::host) fn bind_source_pilot(&mut self, valid: &Arc<AtomicBool>) {
        self.source_pilot
            .as_mut()
            .expect("promoted source scope")
            .witness = Arc::downgrade(valid);
    }

    pub(super) fn note_source_pilot_expired(&self, start: u64, end: u64, reason: &'static str) {
        if let Some(pilot) = &self.source_pilot
            && start < pilot.range.end
            && pilot.range.start < end
            && !pilot.expiry_reported.get()
            && pilot
                .witness
                .upgrade()
                .is_some_and(|valid| !valid.load(Ordering::Acquire))
        {
            pilot.expiry_reported.set(true);
            eprintln!(
                "memory: raw seed first-write revoked reason={reason} trigger={start:#x}..{end:#x}"
            );
        }
    }

    pub(in crate::host) fn source_pilot_fault_start(&self, page: u64) -> Option<Instant> {
        self.source_pilot
            .as_ref()
            .filter(|pilot| pilot.range.contains(&page))
            .map(|_| Instant::now())
    }

    pub(in crate::host) fn note_source_pilot_fault(&mut self, started: Instant) {
        let pilot = self
            .source_pilot
            .as_mut()
            .expect("timed original first-write scope");
        pilot.write_faults += 1;
        pilot.write_fault_ns += started.elapsed().as_nanos();
    }

    pub(in crate::host) fn report_source_pilot(&self) {
        if let Some(pilot) = &self.source_pilot {
            eprintln!(
                "memory: raw seed first-write scope promoted_bytes={} native_write_faults={} fault_service_ns={} harvest_reprotected_pages={} harvest_reprotect_ns={} harvest_reprotect_calls={} aggregate_promoted_at_start={} aggregate_promoted_at_exit={} guest_cpu={:#x}..{:#x}",
                pilot.range.end - pilot.range.start,
                pilot.write_faults,
                pilot.write_fault_ns,
                pilot.reprotected_pages,
                pilot.reprotect_ns,
                pilot.reprotect_calls,
                pilot.aggregate_promoted,
                self.promoted_bytes,
                pilot.range.start,
                pilot.range.end,
            );
        }
    }
}
