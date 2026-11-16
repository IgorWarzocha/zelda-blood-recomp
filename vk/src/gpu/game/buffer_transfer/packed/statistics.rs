//! Thread-owned sparse counts of copies actually recorded, not logical requests.
use std::cell::Cell;

#[derive(Clone, Copy, Default)]
struct Counts {
    calls: u64,
    single: u64,
    pieces: u64,
    bytes: u64,
    gather_calls: u64,
    gather_bytes: u64,
    scatter_calls: u64,
    scatter_bytes: u64,
}

thread_local! {
    static COUNTS: Cell<Counts> = Cell::new(Counts::default());
}

pub(super) fn record(pieces: &[(u64, u64, u64, u64)], to_packed: bool) {
    COUNTS.with(|counts| {
        let mut current = counts.get();
        let copied = pieces.iter().map(|piece| piece.3).sum::<u64>();
        current.calls = current.calls.saturating_add(1);
        current.single = current.single.saturating_add(u64::from(pieces.len() == 1));
        current.pieces = current.pieces.saturating_add(pieces.len() as u64);
        current.bytes = current.bytes.saturating_add(copied);
        if to_packed {
            current.gather_calls = current.gather_calls.saturating_add(1);
            current.gather_bytes = current.gather_bytes.saturating_add(copied);
        } else {
            current.scatter_calls = current.scatter_calls.saturating_add(1);
            current.scatter_bytes = current.scatter_bytes.saturating_add(copied);
        }
        counts.set(current);
        if current.calls >= 256 && current.calls.is_power_of_two() {
            eprintln!(
                "vk.packed_copy calls={} single_piece={} pieces={} copied_bytes={} gather_calls={} gather_bytes={} scatter_calls={} scatter_bytes={}; exact recorded copy volume, ordinary residency, hazards and overwrite callbacks retained",
                current.calls, current.single, current.pieces, current.bytes,
                current.gather_calls, current.gather_bytes, current.scatter_calls,
                current.scatter_bytes,
            );
        }
    });
}
