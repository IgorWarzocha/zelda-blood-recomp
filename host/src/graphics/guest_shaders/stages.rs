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
mod scalars {
    //! Retain source-only scalar structure while any installed source remains live.
    use super::*;
    use std::sync::{RwLock, Weak};

    struct Entry {
        source: Weak<n::Source>,
        program: n::ScalarProgram,
    }

    #[derive(Default)]
    struct Inner {
        entries: HashMap<usize, Entry>,
        inserted: usize,
    }

    #[derive(Default)]
    pub(super) struct Programs(RwLock<Inner>);

    impl Programs {
        pub(super) fn get(
            &self,
            source: &Arc<n::Source>,
            analysis: &n::Analysis,
        ) -> n::ScalarProgram {
            let identity = Arc::as_ptr(source) as usize;
            // The weak source keeps its allocation identity unrecyclable. The
            // program retains expression nodes, never queued words or geometry.
            if let Some(entry) = self.0.read().unwrap().entries.get(&identity) {
                return entry.program.clone();
            }
            let extents = analysis
                .global_roots
                .iter()
                .map(|root| &root.extent)
                .chain(
                    analysis
                        .indexed_global_roots
                        .iter()
                        .map(|root| &root.extent),
                )
                .chain(
                    analysis
                        .image_handle_sources
                        .iter()
                        .flat_map(|source| source.value.loads())
                        .map(|load| &load.root.extent),
                );
            let expressions = extents
                .filter_map(|extent| extent.displacement.as_ref())
                .flat_map(|displacement| displacement.terms.iter())
                .chain(analysis.image_handle_sources.iter().filter_map(
                    |source| match &source.value {
                        n::ImageHandleValue::Scalar(expression) => Some(expression),
                        _ => None,
                    },
                ));
            let program = n::ScalarProgram::new(expressions);
            let mut inner = self.0.write().unwrap();
            if let Some(entry) = inner.entries.get(&identity) {
                return entry.program.clone();
            }
            inner.inserted += 1;
            if inner.inserted >= 64 {
                inner
                    .entries
                    .retain(|_, entry| entry.source.strong_count() != 0);
                inner.inserted = 0;
            }
            inner.entries.insert(
                identity,
                Entry {
                    source: Arc::downgrade(source),
                    program: program.clone(),
                },
            );
            program
        }
    }
}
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
    requests: std::sync::atomic::AtomicU64,
}

impl Cache {
    /// Descriptor admission is a resource-value layer, separate from executable structure.
    fn select_material(
        &self,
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
        let catalogues = &self.catalogues;
        self.selections
            .select(key, directory.resources.descriptor_scope(), |words| {
                let witnesses = directory
                    .stamps(descriptor_usage)?
                    .map(|stamp| stamp.map(|stamp| stamp.witness()));
                let descriptors = Descriptors::select(
                    analysis,
                    words,
                    directory,
                    catalogues,
                    &witnesses,
                    caps.null_descriptor,
                )?;
                let witnesses =
                    directory.selection_witnesses(analysis, words, &descriptors, &witnesses)?;
                let material = match program {
                    Some(program) => resident::Material::new_prepared(descriptors, program, words),
                    None => resident::Material::new(descriptors, analysis, words),
                };
                Ok((material, witnesses))
            })
    }

    /// Bounded aggregate receipts for ordered stage preparation.
    fn requested(&self, stable: &StableCache) -> Result<(), BootFault> {
        thread_local! {
            static LOCAL_REQUESTS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
        }
        let batch = LOCAL_REQUESTS.with(|cell| {
            let next = cell.get() + 1;
            if next >= 64 {
                cell.set(0);
                next
            } else {
                cell.set(next);
                0
            }
        });
        if batch == 0 {
            return Ok(());
        }
        let prev = self
            .requests
            .fetch_add(batch, std::sync::atomic::Ordering::Relaxed);
        let total = prev + batch;
        if total / 1024 != prev / 1024 {
            // Retired material charges remain maintenance at their original
            // cadence; constructing an inactive report is not that maintenance.
            self.selections.maintain_retention();
            self.templates.maintain_sites();
            if ![
                "nvn_stage_template",
                "nvn_scalar_preparation",
                "nvn_descriptor_residency",
                "nvn_stage_preparation",
            ]
            .into_iter()
            .any(platform::frame_trace::event_enabled)
            {
                return Ok(());
            }
            let previous = total - 1;
            self.templates.report(previous);
            let (selections, builds, rows) = self.selections.totals();
            let (slot_receipts, directory_receipts, exact_material_hits, directory_material_hits) =
                self.selections.receipt_totals();
            let (classified, lent) = self.catalogues.row_totals();
            let catalogue_products = self.catalogues.product_totals();
            let (material_link_hits, material_link_builds) = self.templates.executable_totals();
            let (map_reused, map_bytes, resident_directories) = {
                let directories = stable.native.directories.lock().map_err(fault)?;
                let (reused, bytes) = directories.totals();
                (reused, bytes, directories.resident_totals().to_string())
            };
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
                    "previous_requests={previous} scalar_activation_builds={scalar_builds} scalar_activation_hits={scalar_hits} scalar_built_nodes={scalar_built_nodes} scalar_lent_nodes={scalar_lent_nodes} scalar_retained_bytes={scalar_retained_bytes} scalar_retention_refused={scalar_refused} {scalar_continuations}",
                ),
            );
            platform::frame_trace::event(
                "nvn_descriptor_residency",
                format_args!("previous_requests={previous} {resident_directories}",),
            );
            platform::frame_trace::event(
                "nvn_stage_preparation",
                format_args!(
                    "previous_requests={previous} material_hits={selections} material_builds={builds} material_rows_built={rows} catalogue_classified_rows={classified} catalogue_lent_rows={lent} {catalogue_products} directory_reused={map_reused} directory_upload_bytes={map_bytes} native_catalogue_classified_rows={native_classified} native_catalogue_lent_rows={native_lent} native_material_expanded_rows={native_expanded} native_complete_pages={complete_pages} native_complete_page_rows={complete_page_rows} native_complete_builds={complete_builds} native_complete_rows={complete_rows} native_complete_lends={complete_lends} native_complete_lent_rows={complete_lent_rows} material_link_hits={material_link_hits} material_link_builds={material_link_builds} material_slot_receipts={slot_receipts} material_directory_receipts={directory_receipts} material_exact_hits={exact_material_hits} material_directory_hits={directory_material_hits}",
                ),
            );
        }
        Ok(())
    }
}
