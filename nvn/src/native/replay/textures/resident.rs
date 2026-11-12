//! GPU ownership outlives physical prefixes. Guarded native CPU pages fault
//! into a real canonical consumer before their guest mapping can resume.
use super::*;
mod buffer_bridge;
mod buffer_import;
mod consumer_owner;
mod scratch;
pub(in crate::native::replay) use scratch::Scratch;
use crate::native::virtual_pool::Span;
use std::sync::atomic::{AtomicU32, Ordering};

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
pub(in crate::native::replay) use overwrite::{
    ClearOverwrite, ClearPreparation, observe_command_clear,
};
mod pool;
mod runtime;
