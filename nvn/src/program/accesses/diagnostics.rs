//! Original backing ownership and avoided copying, counted once per source.
use crate::{allocation::GuestOrigin, program::ordered::PhysicalAccess};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};

static BOOKS: AtomicU64 = AtomicU64::new(0);
static LIVE_BOOKS: AtomicU64 = AtomicU64::new(0);
static LIVE_BYTES: AtomicU64 = AtomicU64::new(0);
static PEAK_BYTES: AtomicU64 = AtomicU64::new(0);
static SEALED: AtomicU64 = AtomicU64::new(0);
static ROWS: AtomicU64 = AtomicU64::new(0);
static VIEWS: AtomicU64 = AtomicU64::new(0);

pub(super) fn created(bytes: usize) {
    BOOKS.fetch_add(1, Ordering::Relaxed);
    LIVE_BOOKS.fetch_add(1, Ordering::Relaxed);
    let live = LIVE_BYTES.fetch_add(bytes as u64, Ordering::Relaxed) + bytes as u64;
    PEAK_BYTES.fetch_max(live, Ordering::Relaxed);
}

pub(super) fn retired(bytes: usize) {
    LIVE_BYTES.fetch_sub(bytes as u64, Ordering::Relaxed);
    LIVE_BOOKS.fetch_sub(1, Ordering::Relaxed);
}

pub(super) fn sealed(rows: usize, views: usize) {
    ROWS.fetch_add(rows as u64, Ordering::Relaxed);
    VIEWS.fetch_add(views as u64, Ordering::Relaxed);
    let sealed = SEALED.fetch_add(1, Ordering::Relaxed) + 1;
    if sealed & 1023 != 0 {
        return;
    }
    let rows = ROWS.load(Ordering::Relaxed);
    // This is a lower bound on the eliminated duplicate vector payload, not
    // allocation-capacity or RSS savings. Original book capacity is separate.
    let payload = size_of::<PhysicalAccess>() + size_of::<Option<Arc<GuestOrigin>>>();
    platform::frame_trace::event(
        "nvn_physical_accesses",
        format_args!(
            "books={} sealed_books={sealed} rows={rows} operation_views={} avoided_row_copies={rows} avoided_payload_bytes={} live_books={} live_capacity_bytes={} peak_capacity_bytes={}",
            BOOKS.load(Ordering::Relaxed),
            VIEWS.load(Ordering::Relaxed),
            rows * payload as u64,
            LIVE_BOOKS.load(Ordering::Relaxed),
            LIVE_BYTES.load(Ordering::Relaxed),
            PEAK_BYTES.load(Ordering::Relaxed),
        ),
    );
}
