//! Bounded aggregate receipts shared by legacy compute and retained draw plans.
use super::*;

impl Cache {
    pub(super) fn requested(
        &mut self,
        compilation: &Compilation,
        stable: &StableCache,
    ) -> Result<(), BootFault> {
        self.requests += 1;
        if self.requests % 1024 == 0 {
            // Retired material charges remain maintenance at their original
            // cadence; constructing an inactive report is not that maintenance.
            self.selections.maintain_retention();
            if ![
                "nvn_stage_template",
                "nvn_view_effects",
                "nvn_scalar_preparation",
                "nvn_material_retention",
                "nvn_descriptor_residency",
                "nvn_stage_preparation",
            ]
            .into_iter()
            .any(platform::frame_trace::event_enabled)
            {
                return Ok(());
            }
            self.templates.report(self.requests - 1);
            let [
                effect_builds,
                effect_lends,
                effect_rows_built,
                effect_rows_lent,
                effect_materials,
                effect_segments,
                effect_merges,
                effect_merge_inputs,
                effect_merge_outputs,
            ] = nvn::DescriptorMaterial::texture_effect_totals();
            let [
                native_requests,
                native_builds,
                native_lends,
                native_failures,
                native_pruned,
            ] = nvn::TextureView::retention_totals();
            let sampler_uses = super::super::descriptors::sampler_use_totals();
            platform::frame_trace::event(
                "nvn_view_effects",
                format_args!(
                    "previous_requests={} view_builds={effect_builds} view_lends={effect_lends} rows_built={effect_rows_built} rows_lent={effect_rows_lent} materials={effect_materials} segments={effect_segments} overlap_merges={effect_merges} overlap_input_rows={effect_merge_inputs} overlap_output_rows={effect_merge_outputs} native_requests={native_requests} native_builds={native_builds} native_lends={native_lends} native_failures={native_failures} native_pruned={native_pruned} {sampler_uses}",
                    self.requests - 1,
                ),
            );
            let (selections, builds, rows) = self.selections.totals();
            let (slot_receipts, directory_receipts, exact_material_hits, directory_material_hits) =
                self.selections.receipt_totals();
            let (classified, lent) = self.catalogues.row_totals();
            let catalogue_products = self.catalogues.product_totals();
            let (view_builds, view_lends) =
                crate::graphics::guest_memory::DescriptorTexture::totals();
            let (map_reused, map_bytes, resident_directories) = {
                let directories = stable.native.directories.lock().map_err(fault)?;
                let (reused, bytes) = directories.totals();
                (reused, bytes, directories.resident_totals().to_string())
            };
            let binding_products = nvn::binding_product_totals();
            let (native_classified, native_lent, native_expanded) =
                stable.native.native_rows.totals();
            let [
                complete_pages,
                complete_page_rows,
                complete_builds,
                complete_rows,
                complete_lends,
                complete_lent_rows,
            ] = stable.native.native_rows.complete_totals();
            let (
                scalar_builds,
                scalar_hits,
                scalar_built_nodes,
                scalar_lent_nodes,
                scalar_retained_bytes,
                scalar_refused,
            ) = n::ScalarProgram::retention_totals();
            let scalar_continuations = n::ScalarProgram::continuation_totals();
            platform::frame_trace::event(
                "nvn_scalar_preparation",
                format_args!(
                    "previous_requests={} scalar_activation_builds={scalar_builds} scalar_activation_hits={scalar_hits} scalar_built_nodes={scalar_built_nodes} scalar_lent_nodes={scalar_lent_nodes} scalar_retained_bytes={scalar_retained_bytes} scalar_retention_refused={scalar_refused} {scalar_continuations}",
                    self.requests - 1,
                ),
            );
            let ubo_ignored = self.ubo_ignored_candidates;
            let ubo_projected_hits = self.ubo_projected_hits;
            let misses = &self.misses;
            let planning = &self.planning;
            let recipe_history = &self.recipe_history;
            // Every event detail has a 4 KiB bound. Keep these original counters
            // in separately bounded records joined by the request ordinal.
            if platform::frame_trace::event_enabled("nvn_material_retention") {
                let material_retention = self.selections.retention_totals();
                platform::frame_trace::event(
                    "nvn_material_retention",
                    format_args!(
                        "previous_requests={} {material_retention}",
                        self.requests - 1
                    ),
                );
            }
            platform::frame_trace::event(
                "nvn_descriptor_residency",
                format_args!(
                    "previous_requests={} {resident_directories} {binding_products}",
                    self.requests - 1,
                ),
            );
            let (recipe_entries, recipe_source_evictions, recipe_stage_evictions) = self
                .entries
                .iter()
                .map(recipes::Recipes::retention_totals)
                .fold((0, 0, 0), |a, b| (a.0 + b.0, a.1 + b.1, a.2 + b.2));
            platform::frame_trace::event(
                "nvn_stage_preparation",
                format_args!(
                    "previous_requests={} recipe_hits={} material_hits={selections} material_builds={builds} material_rows_built={rows} catalogue_classified_rows={classified} catalogue_lent_rows={lent} {catalogue_products} descriptor_view_builds={view_builds} descriptor_view_lends={view_lends} directory_reused={map_reused} directory_upload_bytes={map_bytes} native_catalogue_classified_rows={native_classified} native_catalogue_lent_rows={native_lent} native_material_expanded_rows={native_expanded} native_complete_pages={complete_pages} native_complete_page_rows={complete_page_rows} native_complete_builds={complete_builds} native_complete_rows={complete_rows} native_complete_lends={complete_lends} native_complete_lent_rows={complete_lent_rows} material_link_hits={} material_link_builds={} material_slot_receipts={slot_receipts} material_directory_receipts={directory_receipts} material_exact_hits={exact_material_hits} material_directory_hits={directory_material_hits} {misses} {planning} {recipe_history} recipe_entries={recipe_entries} recipe_source_evictions={recipe_source_evictions} recipe_stage_evictions={recipe_stage_evictions} recipe_ubo_ignored_candidates={ubo_ignored} recipe_ubo_projected_hits={ubo_projected_hits}",
                    self.requests - 1,
                    self.recipe_hits,
                    compilation.material_link_hits,
                    compilation.material_link_builds,
                ),
            );
        }
        Ok(())
    }
}
