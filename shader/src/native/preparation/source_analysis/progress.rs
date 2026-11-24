//! Bounded progress receipts; weak metadata is not retained decoded IR.
use super::*;

impl Queue {
    pub(super) fn progress(&self) -> Progress {
        Progress {
            submitted: self.submitted,
            completed: self.completed,
            flight_completed: self.flight_completed,
            queued: self.jobs.len(),
            input_bytes: self.bytes,
            peak_queued: self.peak_queued,
            peak_input_bytes: self.peak_input_bytes,
            active: self.running.len(),
            ready: self.ready_receipts.len(),
            coalesced: self.coalesced,
            superseded: self.superseded,
            promoted_binds: self.promoted_binds,
            retired_unused: self.retired_unused,
            pressure: self.pressure,
            expired: self.expired,
            failures: self.failures,
            requests: self.requests,
            pending_joins: self.pending_joins,
            join_us: self.join_us,
            max_join_us: self.max_join_us,
            observed: self.observed,
            reused: self.reused,
            receipt_mismatch: self.receipt_mismatch,
            pending_requests: self.pending_requests,
        }
    }
}
pub(super) struct Progress {
    submitted: u64,
    pub(super) completed: u64,
    flight_completed: u64,
    queued: usize,
    input_bytes: usize,
    peak_queued: usize,
    peak_input_bytes: usize,
    active: usize,
    ready: usize,
    coalesced: u64,
    superseded: u64,
    promoted_binds: u64,
    retired_unused: u64,
    pub(super) pressure: u64,
    expired: u64,
    failures: u64,
    pub(super) requests: u64,
    pending_joins: u64,
    join_us: u64,
    max_join_us: u64,
    pub(super) observed: u64,
    reused: u64,
    receipt_mismatch: u64,
    pending_requests: u64,
}

impl Pool {
    pub(super) fn report(&self, p: &Progress) {
        eprintln!(
            "native.source_analysis_progress submitted={} completed={} flight_completed={} queued={} input_bytes={} peak_queued={} peak_input_bytes={} active={} ready_receipts={} coalesced={} superseded={} promoted_binds={} retired_unused_receipts={} pressure={} expired={} failures={} ordered_joins={} suspended_joins={} join_us={} max_join_us={} observed={} shared_analysis={} receipt_mismatch={} pending_requests={} enqueue_skipped={} workers={} {}; weak bind receipts and actual decoded cache charged separately",
            p.submitted,
            p.completed,
            p.flight_completed,
            p.queued,
            p.input_bytes,
            p.peak_queued,
            p.peak_input_bytes,
            p.active,
            p.ready,
            p.coalesced,
            p.superseded,
            p.promoted_binds,
            p.retired_unused,
            p.pressure,
            p.expired,
            p.failures,
            p.requests,
            p.pending_joins,
            p.join_us,
            p.max_join_us,
            p.observed,
            p.reused,
            p.receipt_mismatch,
            p.pending_requests,
            self.enqueue_skipped.load(Ordering::Relaxed),
            self.workers.load(Ordering::Acquire),
            ampere_spirv::DecodedSource::recent_cache_progress(),
        );
    }
}

impl Source {
    /// Snapshot actual progress without joining or cancelling optional work.
    pub fn report_analysis_progress() {
        if let Some(pool) = POOL.get() {
            let progress = pool.queue.lock().unwrap().progress();
            pool.report(&progress);
        }
    }
}
