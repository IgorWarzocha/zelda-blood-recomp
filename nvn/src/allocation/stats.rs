//! Physical reservations and logical leases are different accounting domains.
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[derive(Default)]
pub(super) struct Counters {
    pub allocation_calls: AtomicU64,
    pub map_calls: AtomicU64,
    pub blocks: AtomicU64,
    pub reserved_bytes: AtomicU64,
    pub idle_bytes: AtomicU64,
    leases: AtomicU64,
    used_bytes: AtomicU64,
    requests: AtomicU64,
    pooled: AtomicU64,
    reused: AtomicU64,
    dedicated: AtomicU64,
}

impl Counters {
    pub fn lease(&self, bytes: u64, pooled: bool, reused: bool) {
        self.leases.fetch_add(1, Relaxed);
        self.used_bytes.fetch_add(bytes, Relaxed);
        if pooled {
            self.pooled.fetch_add(1, Relaxed);
        } else {
            self.dedicated.fetch_add(1, Relaxed);
        }
        if reused {
            self.reused.fetch_add(1, Relaxed);
        }
        let requests = self.requests.fetch_add(1, Relaxed) + 1;
        if requests.is_multiple_of(256) {
            self.emit();
        }
    }

    pub fn release(&self, bytes: u64) {
        self.leases.fetch_sub(1, Relaxed);
        self.used_bytes.fetch_sub(bytes, Relaxed);
    }

    pub fn emit(&self) {
        if !platform::frame_trace::event_enabled("nvn_memory_pool") {
            return;
        }
        let reserved = self.reserved_bytes.load(Relaxed);
        let used = self.used_bytes.load(Relaxed);
        platform::frame_trace::event(
            "nvn_memory_pool",
            format_args!(
                "requests={} pooled_leases={} reused_leases={} dedicated_leases={} allocation_calls={} map_calls={} live_blocks={} reserved_bytes={reserved} live_leases={} leased_bytes={used} free_bytes={} idle_bytes={}",
                self.requests.load(Relaxed),
                self.pooled.load(Relaxed),
                self.reused.load(Relaxed),
                self.dedicated.load(Relaxed),
                self.allocation_calls.load(Relaxed),
                self.map_calls.load(Relaxed),
                self.blocks.load(Relaxed),
                self.leases.load(Relaxed),
                reserved.saturating_sub(used),
                self.idle_bytes.load(Relaxed),
            ),
        );
    }
}
