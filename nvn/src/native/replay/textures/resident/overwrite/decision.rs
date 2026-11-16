//! Admission reasons and bounded command-clear observations; no payload reads.
use super::ClearOverwrite;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[derive(Clone, Copy, Debug)]
pub(in crate::native::replay) enum ClearFallback {
    Audit,
    Shape,
    SplitBacking,
    PreparedAlias,
    AuditedAlias,
    Fragmented,
    CpuObservation,
    BufferWitness,
}
pub(in crate::native::replay) enum ClearPreparation {
    Ready(ClearOverwrite),
    Fallback(ClearFallback),
}
impl ClearPreparation {
    pub(in crate::native::replay) fn into_plan(self) -> Option<ClearOverwrite> {
        match self {
            Self::Ready(plan) => Some(plan),
            Self::Fallback(_) => None,
        }
    }
}

pub(in crate::native::replay) fn observe_command_clear(
    serial: u64,
    fallback: Option<ClearFallback>,
    dirty_texel_bytes: u64,
    prior_aliases: usize,
) {
    static TRANSACTIONS: AtomicU64 = AtomicU64::new(0);
    static DIRTY: AtomicU64 = AtomicU64::new(0);
    static TEXELS: AtomicU64 = AtomicU64::new(0);
    static FALLBACKS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
    let n = if let Some(reason) = fallback {
        FALLBACKS[reason as usize].fetch_add(1, Relaxed) + 1
    } else {
        DIRTY.fetch_add(u64::from(dirty_texel_bytes != 0), Relaxed);
        TEXELS.fetch_add(dirty_texel_bytes, Relaxed);
        TRANSACTIONS.fetch_add(1, Relaxed) + 1
    };
    if n.is_power_of_two() {
        eprintln!(
            "nvn: command clear overwrite serial={serial} decision={fallback:?} count={n} transactions={} dirty_transactions={} discarded_dirty_texel_bytes={} latest_dirty_texels={dirty_texel_bytes} prior_aliases={prior_aliases}; real clear recorded before ownership commit, exact texels not ticket readback volume",
            TRANSACTIONS.load(Relaxed),
            DIRTY.load(Relaxed),
            TEXELS.load(Relaxed)
        );
    }
}
