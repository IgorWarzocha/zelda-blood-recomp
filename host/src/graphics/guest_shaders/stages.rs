//! Prepare native stages from ordered procedure invocations.
use super::{
    descriptors::Descriptors,
    pools::{Catalogues, CheckedView, Pools},
    resident::{StableCache, StagePacket},
    roots::Window,
    *,
};
use crate::graphics::guest_memory::{DescriptorCached, DescriptorScope, DescriptorWitness};

mod materials;
mod scalars;
mod template;
pub(in crate::graphics) use template::{
    StageInvocation, StageInvocationRequest, StagePackets, StageProcedure, StageProcedures,
    StageSite, StageTemplate,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct RootWords {
    pub flags: u32,
    pub alpha_reference: u32,
    pub first_mesh_group: u32,
}

#[derive(Default)]
pub(super) struct Cache {
    selections: materials::Selections,
    catalogues: Catalogues,
    pointers: crate::graphics::guest_memory::PointerHistory,
    scalar_programs: scalars::Programs,
    templates: template::Registry,
    requests: u64,
}

impl Cache {
    /// Descriptor admission is a resource-value layer, separate from executable structure.
    fn select_material(
        &mut self,
        source: &Arc<n::Source>,
        analysis: &n::Analysis,
        descriptor_usage: [bool; 2],
        words: Arc<[Option<u32>]>,
        directory: &Pools<'_>,
        caps: &nvn::GpuCaps,
        program: Option<&resident::QualificationProgram>,
    ) -> Result<materials::Selected, BootFault> {
        let key = materials::Key {
            source: source.identity(),
            directories: directory.identities(descriptor_usage),
            words,
            null_descriptor: caps.null_descriptor,
        };
        let catalogues = &mut self.catalogues;
        self.selections.select(key, directory.resources.descriptor_scope(), |words| {
            let witnesses = directory.stamps(descriptor_usage)?.map(|stamp| stamp.map(|stamp| stamp.witness()));
            let descriptors = Descriptors::select(analysis, words, directory, catalogues, &witnesses, caps.null_descriptor)?;
            static TRACE_WIDE: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
                std::env::var_os("ZELDA_TRACE_WIDE_TEXTURE_SELECTION").is_some()
            });
            if *TRACE_WIDE {
                let elements = descriptors.images.iter().map(|group| group.elements.len()).sum::<usize>();
                if elements >= 64 {
                    let unknown = analysis.images.iter().zip(words).filter(|(_, word)| word.is_none())
                        .map(|(usage, _)| (usage.instruction, usage.handle,
                            analysis.image_handle_sources.iter().find(|fact| fact.instruction == usage.instruction)
                                .map(|fact| match &fact.value { n::ImageHandleValue::Loaded(_) => "loaded", n::ImageHandleValue::Scalar(_) => "scalar" })))
                        .collect::<Vec<_>>();
                    eprintln!("nvn: wide texture selection source={} stage={:?} elements={elements} unknown={unknown:?}",
                        startup::hex(source.identity()), analysis.program.stage);
                }
            }
            let witnesses = directory.selection_witnesses(analysis, words, &descriptors, &witnesses)?;
            let material = match program {
                Some(program) => resident::Material::new_prepared(descriptors, program, words),
                None => resident::Material::new(descriptors, analysis, words),
            };
            Ok((material, witnesses))
        })
    }

    /// Bounded aggregate receipts for ordered stage preparation.
    fn requested(
        &mut self,
        compilation: &Compilation,
        stable: &StableCache,
    ) -> Result<(), BootFault> {
        self.requests += 1;
        if self.requests % 1024 == 0 {
            // Retired material charges remain maintenance at their original
            // cadence; constructing an inactive report is not that maintenance.
            self.selections.maintain_retention();
            self.templates.maintain_sites();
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
            let sampler_uses = super::descriptors::sampler_use_totals();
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
            platform::frame_trace::event(
                "nvn_stage_preparation",
                format_args!(
                    "previous_requests={} material_hits={selections} material_builds={builds} material_rows_built={rows} catalogue_classified_rows={classified} catalogue_lent_rows={lent} {catalogue_products} descriptor_view_builds={view_builds} descriptor_view_lends={view_lends} directory_reused={map_reused} directory_upload_bytes={map_bytes} native_catalogue_classified_rows={native_classified} native_catalogue_lent_rows={native_lent} native_material_expanded_rows={native_expanded} native_complete_pages={complete_pages} native_complete_page_rows={complete_page_rows} native_complete_builds={complete_builds} native_complete_rows={complete_rows} native_complete_lends={complete_lends} native_complete_lent_rows={complete_lent_rows} material_link_hits={} material_link_builds={} material_slot_receipts={slot_receipts} material_directory_receipts={directory_receipts} material_exact_hits={exact_material_hits} material_directory_hits={directory_material_hits}",
                    self.requests - 1,
                    compilation.material_link_hits,
                    compilation.material_link_builds,
                ),
            );
        }
        Ok(())
    }
}
