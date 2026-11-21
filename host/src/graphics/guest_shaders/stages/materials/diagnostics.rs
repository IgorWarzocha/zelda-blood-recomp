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
    pub(super) breakdown: [usize; 7],
    pub(super) footprint: crate::graphics::guest_shaders::footprint::Footprint,
    pub(super) history: &'a super::history::History,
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
        let Self {
            entries,
            rows,
            history,
            footprint,
            ..
        } = self;
        let [
            words,
            direct,
            declarations,
            samplers,
            floor,
            shared,
            catalogues,
        ] = self.breakdown;
        write!(
            f,
            "material_key_misses={key_misses} material_slot_revoked={slot_revoked} material_directory_revoked={directory_revoked} material_oversized={oversized} material_evictions={evictions} material_entries={entries} material_retained_rows={rows} material_word_rows={words} material_direct_rows={direct} material_declaration_rows={declarations} material_sampler_rows={samplers} material_floor_rows={floor} material_shared_rows={shared} material_shared_catalogues={catalogues} {history} {footprint}"
        )
    }
}
