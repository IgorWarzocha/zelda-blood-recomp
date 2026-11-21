//! Counts reuse failure and budget pressure at already executed cache decisions.
use std::fmt;

#[derive(Default)]
pub(super) struct RetentionTotals {
    pub key_misses: u64,
    pub slot_revoked: u64,
    pub directory_revoked: u64,
    pub oversized: u64,
    pub evictions: u64,
}

pub(in crate::graphics::guest_shaders::stages) struct Snapshot<'a> {
    pub(super) totals: &'a RetentionTotals,
    pub(super) entries: usize,
    pub(super) rows: usize,
}

impl fmt::Display for Snapshot<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let RetentionTotals {
            key_misses,
            slot_revoked,
            directory_revoked,
            oversized,
            evictions,
        } = self.totals;
        let Self { entries, rows, .. } = self;
        write!(
            f,
            "material_key_misses={key_misses} material_slot_revoked={slot_revoked} material_directory_revoked={directory_revoked} material_oversized={oversized} material_evictions={evictions} material_entries={entries} material_retained_rows={rows}"
        )
    }
}
