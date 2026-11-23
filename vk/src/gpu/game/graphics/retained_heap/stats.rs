//! Low-volume cumulative receipts for resident descriptor publication.
use std::sync::atomic::{AtomicU64, Ordering};
static REQUESTS: AtomicU64 = AtomicU64::new(0);
static INDEXED: AtomicU64 = AtomicU64::new(0);
static SHARED_ARRAYS: AtomicU64 = AtomicU64::new(0);
static PRIVATE_ARRAYS: AtomicU64 = AtomicU64::new(0);
static ORDINALS: AtomicU64 = AtomicU64::new(0);
static LENDS: AtomicU64 = AtomicU64::new(0);
static GENERATIONS: AtomicU64 = AtomicU64::new(0);
static GENERATION_LENDS: AtomicU64 = AtomicU64::new(0);
static GENERATION_FORKS: AtomicU64 = AtomicU64::new(0);
static WRITE_BATCHES: AtomicU64 = AtomicU64::new(0);
static CONFLICTS: AtomicU64 = AtomicU64::new(0);
static HEAP_FALLBACKS: AtomicU64 = AtomicU64::new(0);
static CELLS: AtomicU64 = AtomicU64::new(0);
static LIVE_CELLS: AtomicU64 = AtomicU64::new(0);
static ARRAY_BYTES: AtomicU64 = AtomicU64::new(0);
static ARRAY_PEAK: AtomicU64 = AtomicU64::new(0);
static ARRAY_METADATA: AtomicU64 = AtomicU64::new(0);
static HEAP_BYTES: AtomicU64 = AtomicU64::new(0);
static RESIDENT_HEAP_BYTES: AtomicU64 = AtomicU64::new(0);
static ARRAY_REFUSALS: AtomicU64 = AtomicU64::new(0);
static CELL_REFUSALS: AtomicU64 = AtomicU64::new(0);
static RESIDENT_CELLS: AtomicU64 = AtomicU64::new(0);
static BINDS: AtomicU64 = AtomicU64::new(0);
static BIND_LENDS: AtomicU64 = AtomicU64::new(0);
static BINDING_ARRAY_BUILDS: AtomicU64 = AtomicU64::new(0);
static BINDING_ARRAY_LENDS: AtomicU64 = AtomicU64::new(0);
static BINDING_ARRAY_ROWS_BUILT: AtomicU64 = AtomicU64::new(0);
static BINDING_ARRAY_ROWS_LENT: AtomicU64 = AtomicU64::new(0);
static SINGLETON_BUILDS: AtomicU64 = AtomicU64::new(0);
static SINGLETON_LENDS: AtomicU64 = AtomicU64::new(0);
static GENERIC_ARRAYS: AtomicU64 = AtomicU64::new(0);
static GENERIC_ROWS: AtomicU64 = AtomicU64::new(0);
static COMPLETE_TABLE_CANONICAL_LENDS: AtomicU64 = AtomicU64::new(0);
#[derive(Default)]
pub(super) struct Work {
    pub shared: u64,
    pub private: u64,
    pub published: u64,
    pub lent: u64,
    pub write_batches: u64,
    pub conflicts: u64,
    pub fallback: bool,
    pub binding_array_builds: u64,
    pub binding_array_lends: u64,
    pub binding_array_rows_built: u64,
    pub binding_array_rows_lent: u64,
    pub singleton_builds: u64,
    pub singleton_lends: u64,
    pub generic_arrays: u64,
    pub generic_rows: u64,
    pub complete_table_canonical_lends: u64,
}
pub(super) fn array_generation() {
    GENERATIONS.fetch_add(1, Ordering::Relaxed);
}
pub(super) fn array_generation_lent() {
    GENERATION_LENDS.fetch_add(1, Ordering::Relaxed);
}
pub(super) fn array_generation_forked() {
    GENERATION_FORKS.fetch_add(1, Ordering::Relaxed);
}
pub(super) fn cell_published(resident: bool) {
    if resident {
        RESIDENT_CELLS.fetch_add(1, Ordering::Relaxed);
    }
    CELLS.fetch_add(1, Ordering::Relaxed);
    LIVE_CELLS.fetch_add(1, Ordering::Relaxed);
}
pub(super) fn cell_retired() {
    LIVE_CELLS.fetch_sub(1, Ordering::Relaxed);
}
pub(super) fn array_metadata(bytes: u64, add: bool) {
    if add {
        ARRAY_METADATA.fetch_add(bytes, Ordering::Relaxed);
    } else {
        ARRAY_METADATA.fetch_sub(bytes, Ordering::Relaxed);
    }
}
pub(super) fn heap_storage(bytes: u64, add: bool, resident: bool) {
    for counter in [Some(&HEAP_BYTES), resident.then_some(&RESIDENT_HEAP_BYTES)]
        .into_iter()
        .flatten()
    {
        if add {
            counter.fetch_add(bytes, Ordering::Relaxed);
        } else {
            counter.fetch_sub(bytes, Ordering::Relaxed);
        }
    }
}
pub(super) fn array_refused() {
    ARRAY_REFUSALS.fetch_add(1, Ordering::Relaxed);
}
pub(super) fn cell_refused() {
    CELL_REFUSALS.fetch_add(1, Ordering::Relaxed);
}
pub(super) fn arrays(delta: u64, add: bool) {
    if add {
        let n = ARRAY_BYTES.fetch_add(delta, Ordering::Relaxed) + delta;
        ARRAY_PEAK.fetch_max(n, Ordering::Relaxed);
    } else {
        ARRAY_BYTES.fetch_sub(delta, Ordering::Relaxed);
    }
}
pub(super) fn bind(lent: bool) {
    if lent {
        BIND_LENDS.fetch_add(1, Ordering::Relaxed);
    } else {
        BINDS.fetch_add(1, Ordering::Relaxed);
    }
}
pub(super) fn snapshot(work: Option<&Work>) {
    if let Some(work) = work {
        INDEXED.fetch_add(1, Ordering::Relaxed);
        product(work);
    }
    let requests = REQUESTS.fetch_add(1, Ordering::Relaxed) + 1;
    if requests % 256 != 0 || !platform::frame_trace::event_enabled("nvn_resident_heap") {
        return;
    }
    let load = |v: &AtomicU64| v.load(Ordering::Relaxed);
    platform::frame_trace::event(
        "nvn_resident_heap",
        format_args!(
            "requests={requests} indexed={} shared_arrays={} private_arrays={} ordinal_publications={} ordinal_lends={} ordinal_conflicts={} private_heaps={} cell_publications={} live_cells={} array_bytes={} array_peak_bytes={} heap_binds={} heap_bind_lends={} array_metadata_bytes={} heap_storage_bytes={} resident_heap_storage_bytes={} array_budget_refusals={} cell_capacity_refusals={} resident_cell_publications={} array_generations={} array_generation_lends={} array_generation_forks={} ordinal_write_batches={} binding_array_builds={} binding_array_lends={} binding_array_rows_built={} binding_array_rows_lent={} singleton_builds={} singleton_lends={} generic_arrays={} generic_rows={} complete_table_canonical_lends={}",
            load(&INDEXED),
            load(&SHARED_ARRAYS),
            load(&PRIVATE_ARRAYS),
            load(&ORDINALS),
            load(&LENDS),
            load(&CONFLICTS),
            load(&HEAP_FALLBACKS),
            load(&CELLS),
            load(&LIVE_CELLS),
            load(&ARRAY_BYTES),
            load(&ARRAY_PEAK),
            load(&BINDS),
            load(&BIND_LENDS),
            load(&ARRAY_METADATA),
            load(&HEAP_BYTES),
            load(&RESIDENT_HEAP_BYTES),
            load(&ARRAY_REFUSALS),
            load(&CELL_REFUSALS),
            load(&RESIDENT_CELLS),
            load(&GENERATIONS),
            load(&GENERATION_LENDS),
            load(&GENERATION_FORKS),
            load(&WRITE_BATCHES),
            load(&BINDING_ARRAY_BUILDS),
            load(&BINDING_ARRAY_LENDS),
            load(&BINDING_ARRAY_ROWS_BUILT),
            load(&BINDING_ARRAY_ROWS_LENT),
            load(&SINGLETON_BUILDS),
            load(&SINGLETON_LENDS),
            load(&GENERIC_ARRAYS),
            load(&GENERIC_ROWS),
            load(&COMPLETE_TABLE_CANONICAL_LENDS)
        ),
    );
}

/// Product publication contributes real table work without inventing a launch.
pub(super) fn product(w: &Work) {
    BINDING_ARRAY_BUILDS.fetch_add(w.binding_array_builds, Ordering::Relaxed);
    BINDING_ARRAY_LENDS.fetch_add(w.binding_array_lends, Ordering::Relaxed);
    BINDING_ARRAY_ROWS_BUILT.fetch_add(w.binding_array_rows_built, Ordering::Relaxed);
    BINDING_ARRAY_ROWS_LENT.fetch_add(w.binding_array_rows_lent, Ordering::Relaxed);
    SINGLETON_BUILDS.fetch_add(w.singleton_builds, Ordering::Relaxed);
    SINGLETON_LENDS.fetch_add(w.singleton_lends, Ordering::Relaxed);
    GENERIC_ARRAYS.fetch_add(w.generic_arrays, Ordering::Relaxed);
    GENERIC_ROWS.fetch_add(w.generic_rows, Ordering::Relaxed);
    COMPLETE_TABLE_CANONICAL_LENDS.fetch_add(w.complete_table_canonical_lends, Ordering::Relaxed);

    SHARED_ARRAYS.fetch_add(w.shared, Ordering::Relaxed);
    PRIVATE_ARRAYS.fetch_add(w.private, Ordering::Relaxed);
    ORDINALS.fetch_add(w.published, Ordering::Relaxed);
    LENDS.fetch_add(w.lent, Ordering::Relaxed);
    WRITE_BATCHES.fetch_add(w.write_batches, Ordering::Relaxed);
    CONFLICTS.fetch_add(w.conflicts, Ordering::Relaxed);
    HEAP_FALLBACKS.fetch_add(u64::from(w.fallback), Ordering::Relaxed);
}
