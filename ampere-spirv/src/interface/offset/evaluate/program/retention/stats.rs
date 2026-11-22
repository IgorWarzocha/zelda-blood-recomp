//! Aggregate structural work; numeric evaluator state is always private.
use super::{CONTINUATION_BYTES, START_BYTES};
use std::{
    fmt,
    sync::atomic::{AtomicU64, AtomicUsize, Ordering},
};
pub(super) static LIVE_START_BYTES: AtomicUsize = AtomicUsize::new(0);
pub(super) static LIVE_CONTINUATION_BYTES: AtomicUsize = AtomicUsize::new(0);
pub(super) static START_EVICTIONS: AtomicU64 = AtomicU64::new(0);
pub(super) static START_GLOBAL_REFUSED: AtomicU64 = AtomicU64::new(0);
pub(super) static CONTINUATION_GLOBAL_REFUSED: AtomicU64 = AtomicU64::new(0);
pub(super) static START_SOURCE_REFUSED: AtomicU64 = AtomicU64::new(0);
pub(super) static CONTINUATION_SOURCE_REFUSED: AtomicU64 = AtomicU64::new(0);
pub(super) static BUILDS: AtomicU64 = AtomicU64::new(0);
pub(super) static HITS: AtomicU64 = AtomicU64::new(0);
pub(super) static BUILT_NODES: AtomicU64 = AtomicU64::new(0);
pub(super) static LENT_NODES: AtomicU64 = AtomicU64::new(0);
pub(super) static REFUSED: AtomicU64 = AtomicU64::new(0);
pub(super) static EXT_BUILDS: AtomicU64 = AtomicU64::new(0);
pub(super) static EXT_HITS: AtomicU64 = AtomicU64::new(0);
pub(super) static EXT_BUILT_NODES: AtomicU64 = AtomicU64::new(0);
pub(super) static EXT_COPIED_NODES: AtomicU64 = AtomicU64::new(0);
pub(super) static EXT_LENT_NODES: AtomicU64 = AtomicU64::new(0);
pub(super) static EXT_LENT_PREFIX_NODES: AtomicU64 = AtomicU64::new(0);
pub(super) static EXT_EVICTIONS: AtomicU64 = AtomicU64::new(0);
pub(super) static EXT_REFUSED: AtomicU64 = AtomicU64::new(0);
pub(super) static EXT_MAX_BYTES: AtomicUsize = AtomicUsize::new(0);
pub(super) static PRIVATE_GROWTH: AtomicU64 = AtomicU64::new(0);
pub(super) static PRIVATE_NODES: AtomicU64 = AtomicU64::new(0);

pub(super) static SHARED_PREFIX_NODES: AtomicU64 = AtomicU64::new(0);
pub(super) static SUCCESSOR_HITS: AtomicU64 = AtomicU64::new(0);
pub(super) static ANCESTOR_HITS: AtomicU64 = AtomicU64::new(0);
pub(super) static LIVE_INDEX_BYTES: AtomicUsize = AtomicUsize::new(0);
pub(crate) fn private_growth(nodes: usize) {
    PRIVATE_GROWTH.fetch_add(1, Ordering::Relaxed);
    PRIVATE_NODES.fetch_add(nodes as u64, Ordering::Relaxed);
}

pub(crate) fn totals() -> (u64, u64, u64, u64, u64, u64) {
    (
        BUILDS.load(Ordering::Relaxed),
        HITS.load(Ordering::Relaxed),
        BUILT_NODES.load(Ordering::Relaxed),
        LENT_NODES.load(Ordering::Relaxed),
        (LIVE_START_BYTES.load(Ordering::Relaxed) + LIVE_CONTINUATION_BYTES.load(Ordering::Relaxed))
            as u64,
        REFUSED.load(Ordering::Relaxed),
    )
}

pub(crate) struct ContinuationTotals([u64; 14], [u64; 8]);
pub(crate) fn continuation_totals() -> ContinuationTotals {
    ContinuationTotals(
        [
            EXT_BUILDS.load(Ordering::Relaxed),
            EXT_HITS.load(Ordering::Relaxed),
            EXT_BUILT_NODES.load(Ordering::Relaxed),
            EXT_COPIED_NODES.load(Ordering::Relaxed),
            EXT_LENT_NODES.load(Ordering::Relaxed),
            EXT_LENT_PREFIX_NODES.load(Ordering::Relaxed),
            EXT_EVICTIONS.load(Ordering::Relaxed),
            EXT_REFUSED.load(Ordering::Relaxed),
            EXT_MAX_BYTES.load(Ordering::Relaxed) as u64,
            PRIVATE_GROWTH.load(Ordering::Relaxed),
            PRIVATE_NODES.load(Ordering::Relaxed),
            SHARED_PREFIX_NODES.load(Ordering::Relaxed),
            SUCCESSOR_HITS.load(Ordering::Relaxed),
            ANCESTOR_HITS.load(Ordering::Relaxed),
        ],
        [
            LIVE_START_BYTES.load(Ordering::Relaxed) as u64,
            LIVE_CONTINUATION_BYTES.load(Ordering::Relaxed) as u64,
            START_EVICTIONS.load(Ordering::Relaxed),
            START_GLOBAL_REFUSED.load(Ordering::Relaxed),
            CONTINUATION_GLOBAL_REFUSED.load(Ordering::Relaxed),
            START_SOURCE_REFUSED.load(Ordering::Relaxed),
            CONTINUATION_SOURCE_REFUSED.load(Ordering::Relaxed),
            LIVE_INDEX_BYTES.load(Ordering::Relaxed) as u64,
        ],
    )
}
impl fmt::Display for ContinuationTotals {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(
            [
                builds,
                hits,
                built,
                copied,
                lent,
                lent_prefix,
                evictions,
                refused,
                largest,
                private,
                private_nodes,
                shared_prefix,
                successor_hits,
                ancestor_hits,
            ],
            [
                start_live,
                continuation_live,
                start_evictions,
                start_global_refused,
                continuation_global_refused,
                start_source_refused,
                continuation_source_refused,
                index_bytes,
            ],
        ) = self;
        write!(
            out,
            "scalar_continuation_builds={builds} scalar_continuation_hits={hits} scalar_continuation_built_nodes={built} scalar_continuation_copied_nodes={copied} scalar_continuation_lent_nodes={lent} scalar_continuation_lent_prefix_nodes={lent_prefix} scalar_continuation_evictions={evictions} scalar_continuation_refused={refused} scalar_continuation_max_bytes={largest} scalar_private_extensions={private} scalar_private_extension_nodes={private_nodes} scalar_start_retained_bytes={start_live} scalar_continuation_retained_bytes={continuation_live} scalar_start_limit_bytes={START_BYTES} scalar_continuation_limit_bytes={CONTINUATION_BYTES} scalar_start_evictions={start_evictions} scalar_start_global_refused={start_global_refused} scalar_continuation_global_refused={continuation_global_refused} scalar_start_source_refused={start_source_refused} scalar_continuation_source_refused={continuation_source_refused} scalar_continuation_shared_prefix_nodes={shared_prefix} scalar_continuation_successor_hits={successor_hits} scalar_continuation_ancestor_hits={ancestor_hits} scalar_activation_index_bytes={index_bytes}"
        )
    }
}
