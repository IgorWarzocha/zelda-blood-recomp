//! GPU owners survive recording loans. CPU-visible images are snapshotted at
//! release and committed before guest readiness by default. The opt-in C fence
//! policy leaves large mapped images GPU-owned until a real canonical consumer;
//! native raw CPU loads of those images are an explicit experimental risk.
use super::*;
mod buffer_bridge;
mod consumer_owner;
use crate::native::virtual_pool::Span;
use std::sync::atomic::{AtomicU32, Ordering};

fn c_texture_fence_policy() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        let enabled = std::env::var("ZELDA_EXPERIMENT_C_TEXTURE_FENCE_POLICY")
            .is_ok_and(|value| value == "1");
        if enabled {
            eprintln!(
                "nvn: EXPERIMENT C texture fence policy: only mapped targets <=65536 bytes snapshot at ordinary release; larger targets retain GPU ownership until materialized; unhooked native CPU reads may see stale bytes"
            );
        }
        enabled
    })
}

fn eager(reason: u32, explanation: &str) {
    static REPORTED: AtomicU32 = AtomicU32::new(0);
    if REPORTED.fetch_or(reason, Ordering::Relaxed) & reason == 0 {
        eprintln!("nvn: texture residency eager fallback: {explanation}");
    }
}

pub(super) struct Resident {
    pub(super) backing: Span,
    pub(super) dirty: Vec<AttachedTexture>,
    pub(super) pending_writes: Vec<AttachedTexture>,
    pub(super) _dirty_lease: crate::texture_lifetime::Leases,
    pub(super) unsnapshotted: bool,
    force_snapshot: bool,
    // A promoted non-resident volume preserves its old prefix CPU visibility,
    // but records one asynchronous snapshot rather than host-waiting per slice.
    prefix_snapshot: bool,
    cpu_stamp: Option<::memory::CpuWriteStamp>,
    // Exact canonical bytes superseded by a later clear on another native
    // image. They must not be published from this historical image again.
    pub(super) overwritten: Vec<std::ops::Range<usize>>,
}

impl Resident {
    pub(super) fn require_prefix_snapshot(&mut self) {
        self.force_snapshot |= self.prefix_snapshot;
    }
}

fn overlaps(a: u64, n: u64, b: u64, m: u64) -> bool {
    a < b.saturating_add(m) && b < a.saturating_add(n)
}

fn span_overlaps(a: &Span, b: &Span) -> bool {
    (a.serial == b.serial && overlaps(a.offset, a.size, b.offset, b.size))
        || a.cpu_address
            .zip(b.cpu_address)
            .is_some_and(|(x, y)| overlaps(x, a.size, y, b.size))
}

mod alias;
mod consumers;
mod discard;
mod materialize;
mod overwrite;
mod ownership;
mod volumes;
pub(in crate::native::replay) use overwrite::ClearOverwrite;
mod pool;
mod runtime;
