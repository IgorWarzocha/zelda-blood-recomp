//! Trace-only miss attribution for large declared source spans.
use super::{Piece, Span};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

const LIMIT: usize = 128;
static REPORTS: AtomicUsize = AtomicUsize::new(0);

#[derive(Default)]
pub(super) struct SourceMisses {
    input_kinds: u8,
    missing_index: u64,
    expired: u64,
    stale_canonical_or_address: u64,
    failed_closing_proof: u64,
}

impl SourceMisses {
    pub(super) fn capture(
        kind: &'static str,
        input_kinds: u8,
        span: Span,
        pieces: &[Piece],
        versions: &[u64],
        reused: &[bool],
    ) -> Option<Self> {
        if kind != "cpu-input-capture"
            || span.size < 32 * 1024 * 1024
            || !platform::frame_trace::active()
            || REPORTS.fetch_add(1, Relaxed) >= LIMIT
        {
            return None;
        }
        let mut result = Self {
            input_kinds,
            ..Default::default()
        };
        for ((piece, &version), &valid) in pieces.iter().zip(versions).zip(reused) {
            if valid {
                continue;
            }
            let bucket = match &piece.old {
                None => &mut result.missing_index,
                Some(_) if piece.previous.is_none() => &mut result.expired,
                Some(old)
                    if old.proof.canonical_epoch < version
                        || Some(old.proof.address) != piece.span.cpu_address =>
                {
                    &mut result.stale_canonical_or_address
                }
                Some(_) => &mut result.failed_closing_proof,
            };
            *bucket += piece.span.size;
        }
        Some(result)
    }

    pub(super) fn report(&self, logical: u64, fresh: u64, unproven: u64, charge: usize) {
        eprintln!(
            "nvn.source_capture logical_bytes={logical} fresh_bytes={fresh} index_missing_bytes={} expired_bytes={} canonical_or_address_changed_bytes={} native_or_closing_changed_bytes={} fresh_without_proof_bytes={unproven} registry_charge_bytes={charge} inputs_uniform_declared_fixed_root_mask={:#06b}",
            self.missing_index,
            self.expired,
            self.stale_canonical_or_address,
            self.failed_closing_proof,
            self.input_kinds,
        );
    }
}
