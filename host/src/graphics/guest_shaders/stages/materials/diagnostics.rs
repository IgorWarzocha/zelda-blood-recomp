//! Counts reuse failure and budget pressure at already executed cache decisions.
use std::fmt;

#[derive(Default)]
pub(super) struct RetentionTotals {
    pub key_misses: u64,
    pub slot_revoked: u64,
    pub directory_revoked: u64,
    pub oversized: u64,
    pub evictions: u64,
    pub released_products: u64,
    pub released_metadata_bytes: u64,
    pub released_storage_bytes: u64,
}

pub(in crate::graphics::guest_shaders::stages) struct Snapshot<'a> {
    pub(super) totals: &'a RetentionTotals,
    pub(super) entries: usize,
    pub(super) rows: usize,
    pub(super) bytes: [usize; 3],
    pub(super) storage_bytes: u64,
    pub(super) evicted_storage_live_bytes: u64,
    pub(super) breakdown: [usize; 7],
    pub(super) footprint: crate::graphics::guest_shaders::footprint::Reading,
    pub(super) history: &'a super::history::History,
    pub(super) key_reasons: &'a super::keys::Reasons,
}

impl fmt::Display for Snapshot<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let RetentionTotals {
            key_misses,
            slot_revoked,
            directory_revoked,
            oversized,
            evictions,
            released_products,
            released_metadata_bytes,
            released_storage_bytes,
        } = self.totals;
        let Self {
            entries,
            rows,
            history,
            key_reasons,
            footprint,
            storage_bytes,
            evicted_storage_live_bytes,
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
        let [private_bytes, shared_bytes, index_bytes] = self.bytes;
        write!(
            f,
            "material_key_misses={key_misses} material_slot_revoked={slot_revoked} material_directory_revoked={directory_revoked} material_oversized={oversized} material_evictions={evictions} material_scope_released_products={released_products} material_scope_released_metadata_bytes={released_metadata_bytes} material_scope_released_storage_bytes={released_storage_bytes} material_entries={entries} material_retained_rows={rows} material_word_rows={words} material_direct_rows={direct} material_declaration_rows={declarations} material_sampler_rows={samplers} material_floor_rows={floor} material_shared_rows={shared} material_shared_catalogues={catalogues} material_cache_private_bytes={private_bytes} material_cache_shared_bytes={shared_bytes} material_cache_index_bytes={index_bytes} material_cache_storage_bytes={storage_bytes} material_evicted_storage_live_bytes={evicted_storage_live_bytes} {history} {key_reasons} {footprint}"
        )
    }
}
