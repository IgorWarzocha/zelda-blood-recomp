//! Install source/binding recipes once per unchanged queue-state witness.
use super::{
    descriptors::Descriptors,
    pools::{Catalogues, CheckedView, Pools},
    resident::{StableCache, StagePacket},
    roots::Window,
    *,
};
use crate::graphics::guest_memory::{DescriptorCached, DescriptorScope, DescriptorWitness};

mod captured;
mod diagnostics;
pub(in crate::graphics) use captured::Captured;
mod materials;
mod planning;
pub(in crate::graphics) use planning::{Plans, Request as PlanningRequest};
mod recipes;
mod scalars;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct RootWords {
    pub flags: u32,
    pub alpha_reference: u32,
    pub first_mesh_group: u32,
}

pub(super) struct Recipe {
    pub layout: Arc<[nvn::BindingLayout]>,
    pub runtime_directory: bool,
    pub source: Arc<n::Source>,
    pub artifact: Arc<n::Artifact>,
    pub graphics_request: Option<[u8; 32]>,
    pub banks: Banks,
    pub windows: Vec<Window>,
    pub pointer_witness: Option<Arc<crate::graphics::guest_memory::PointerWitness>>,
    pub hint_pointers: Vec<Option<u64>>,
    pub material: Arc<resident::Material>,
    pub words: RootWords,
    pub driver_patch: Option<(u64, u64)>,
    pub patch_first_group: bool,
    pub resident: std::sync::Mutex<Option<(u64, Arc<StagePacket>)>>,
    pub witnesses: Arc<[DescriptorWitness]>,
}

pub(crate) struct StageRequest<'a> {
    pub source: &'a Arc<n::Source>,
    pub bindings: &'a Arc<Bindings>,
    pub launch: Launch,
    pub graphics: Option<&'a Arc<GraphicsInterface>>,
    pub textures: Option<&'a super::super::guest_memory::DescriptorPool>,
    pub samplers: Option<&'a super::super::guest_memory::DescriptorPool>,
    pub words: RootWords,
}

struct Entry {
    _source: Arc<n::Source>,
    bindings: Arc<Bindings>,
    ubo_inputs: u32,
    launch: Launch,
    graphics: Option<Arc<GraphicsInterface>>,
    descriptor_pools: [u64; 2],
    descriptor_usage: [bool; 2],
    words: RootWords,
    // Executables can survive descriptor revisions; only the resource recipe
    // is revoked. Compilation's weak index can still reuse this artifact.
    _artifact: Arc<n::Artifact>,
    recipe: DescriptorCached<Arc<Recipe>>,
}

#[derive(Default)]
pub(super) struct Cache {
    entries: [recipes::Recipes; n::STAGE_COUNT],
    selections: materials::Selections,
    catalogues: Catalogues,
    pointers: crate::graphics::guest_memory::PointerHistory,
    scalar_programs: scalars::Programs,
    planning: planning::Counts,
    requests: u64,
    recipe_hits: u64,
    recipe_history: recipes::History,
    ubo_ignored_candidates: u64,
    ubo_projected_hits: u64,
    misses: diagnostics::Misses,
}

impl Cache {
    pub fn capture(
        &mut self,
        compilation: &mut Compilation,
        input: StageRequest<'_>,
        directory: &Pools<'_>,
        stable: &StableCache,
        device: &mut crate::graphics::native_backend::Preparation,
        plans: Option<&mut Plans>,
    ) -> Result<Captured, BootFault> {
        self.requests += 1;
        if self.requests % 1024 == 0 {
            let (selections, builds, rows) = self.selections.totals();
            let (slot_receipts, directory_receipts, exact_material_hits, directory_material_hits) =
                self.selections.receipt_totals();
            let (classified, lent) = self.catalogues.row_totals();
            let catalogue_products = self.catalogues.product_totals();
            let (view_builds, view_lends) =
                crate::graphics::guest_memory::DescriptorTexture::totals();
            let (map_reused, map_bytes) = stable.native.directories.lock().map_err(fault)?.totals();
            let (native_classified, native_lent, native_expanded) =
                stable.native.native_rows.totals();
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
            let material_retention = self.selections.retention_totals();
            let (recipe_entries, recipe_source_evictions, recipe_stage_evictions) = self
                .entries
                .iter()
                .map(recipes::Recipes::retention_totals)
                .fold((0, 0, 0), |a, b| (a.0 + b.0, a.1 + b.1, a.2 + b.2));
            platform::frame_trace::event(
                "nvn_stage_preparation",
                format_args!(
                    "previous_requests={} recipe_hits={} material_hits={selections} material_builds={builds} material_rows_built={rows} catalogue_classified_rows={classified} catalogue_lent_rows={lent} {catalogue_products} descriptor_view_builds={view_builds} descriptor_view_lends={view_lends} directory_reused={map_reused} directory_upload_bytes={map_bytes} native_catalogue_classified_rows={native_classified} native_catalogue_lent_rows={native_lent} native_material_expanded_rows={native_expanded} material_link_hits={} material_link_builds={} material_slot_receipts={slot_receipts} material_directory_receipts={directory_receipts} material_exact_hits={exact_material_hits} material_directory_hits={directory_material_hits} {misses} {planning} {material_retention} {recipe_history} recipe_entries={recipe_entries} recipe_source_evictions={recipe_source_evictions} recipe_stage_evictions={recipe_stage_evictions} recipe_ubo_ignored_candidates={ubo_ignored} recipe_ubo_projected_hits={ubo_projected_hits}",
                    self.requests - 1,
                    self.recipe_hits,
                    compilation.material_link_hits,
                    compilation.material_link_builds,
                ),
            );
        }
        let info = input.source.info().map_err(fault)?;
        let recipes = &mut self.entries[info.stage.native_index()];
        let source = Arc::as_ptr(input.source) as usize;
        let entries = recipes.source(source);
        let mut analyzed = None;
        let descriptor_usage = if let Some(entry) = entries.as_deref().and_then(|rows| rows.front())
        {
            entry.descriptor_usage
        } else {
            let analysis = input.source.analysis().map_err(fault)?;
            let usage = [
                !analysis.images.is_empty(),
                analysis
                    .images
                    .iter()
                    .copied()
                    .any(super::descriptors::consumes_sampler),
            ];
            analyzed = Some(analysis);
            usage
        };
        let descriptor_pools = directory.identities(descriptor_usage);
        let mut miss = diagnostics::Miss::Source;
        if let Some(entries) = entries
            && let Some((hit, packet, projected)) =
                entries.iter_mut().enumerate().find_map(|(i, entry)| {
                    let before = self.ubo_ignored_candidates;
                    if let Some(reason) =
                        entry.key_miss(&input, descriptor_pools, &mut self.ubo_ignored_candidates)
                    {
                        miss = miss.max(reason);
                        return None;
                    }
                    miss = miss.max(diagnostics::Miss::Descriptors);
                    entry
                        .recipe
                        .with_scope(directory.resources.descriptor_scope(), |recipe| {
                            if recipe
                                .pointer_witness
                                .as_ref()
                                .is_some_and(|w| !directory.resources.pointer_current(w))
                            {
                                miss = diagnostics::Miss::Pointers;
                                return None;
                            }
                            Some((
                                i,
                                Captured::new(recipe.clone(), None),
                                self.ubo_ignored_candidates != before,
                            ))
                        })
                        .flatten()
                })
        {
            self.recipe_hits += 1;
            self.ubo_projected_hits += u64::from(projected);
            let entry = entries.remove(hit).unwrap();
            entries.push_front(entry);
            packet.recipe.material.admit_inputs(device)?;
            return Ok(packet);
        }
        self.misses.record(miss);
        let planned = plans.and_then(|plans| plans.get(&input));
        let planning::Plan {
            analysis,
            banks,
            ubo_inputs,
            tables,
            words,
            mut windows,
            hints,
        } = if let Some(planned) = planned {
            self.planning.used += 1;
            planned?
        } else {
            self.planning.inline += 1;
            let analysis = match analyzed {
                Some(analysis) => analysis,
                None => input.source.analysis().map_err(fault)?,
            };
            let program = self.scalar_programs.get(input.source, &analysis);
            planning::Plan::new(
                &PlanningRequest {
                    source: input.source.clone(),
                    bindings: input.bindings.clone(),
                    launch: input.launch,
                },
                analysis,
                program,
            )?
        };
        let key = materials::Key {
            source: input.source.identity(),
            directories: descriptor_pools,
            words,
            null_descriptor: device.caps().null_descriptor,
        };
        let catalogues = &mut self.catalogues;
        let selected = self.selections.select(key, directory.resources.descriptor_scope(), |words| {
            let witnesses = directory.stamps(descriptor_usage)?
                .map(|stamp| stamp.map(|stamp| stamp.witness()));
            let descriptors = Descriptors::select(
                &analysis,
                words,
                directory,
                catalogues,
                &witnesses,
                device.caps().null_descriptor,
            )?;
            static TRACE_WIDE: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
                std::env::var_os("ZELDA_TRACE_WIDE_TEXTURE_SELECTION").is_some()
            });
            if *TRACE_WIDE {
                let elements = descriptors.images.iter().map(|g| g.elements.len()).sum::<usize>();
                if elements >= 64 {
                    let unknown = analysis.images.iter().zip(words)
                        .filter(|(_, w)| w.is_none()).map(|(u, _)| (u.instruction, u.handle,
                            analysis.image_handle_sources.iter().find(|s| s.instruction == u.instruction)
                                .map(|s| match &s.value { n::ImageHandleValue::Loaded(_) => "loaded", n::ImageHandleValue::Scalar(_) => "scalar" })))
                        .collect::<Vec<_>>();
                    eprintln!("nvn: wide texture selection source={} stage={:?} elements={elements} unknown={unknown:?}",
                        super::startup::hex(input.source.identity()), info.stage);
                }
            }
            let witnesses = directory.selection_witnesses(&analysis, words, &descriptors, &witnesses)?;
            Ok((resident::Material::new(descriptors, &analysis, words), witnesses))
        })?;
        let cache_key = selected.cache_key;
        let material = selected.material;
        let (artifact, link) =
            material.executable(compilation, input.source, input.graphics, device.caps())?;
        let pointer_witness = roots::indexed::append(
            tables,
            &banks,
            input.source,
            input.launch,
            directory.resources,
            &mut self.pointers,
            &mut windows,
            device.trace_fault_source(&input.source.identity()),
        )?;

        let recipe = Arc::new(Recipe {
            layout: link.layout.clone(),
            runtime_directory: link.runtime_directory,
            pointer_witness,
            source: Arc::clone(input.source),
            artifact,
            graphics_request: link.graphics_request,
            hint_pointers: hints,
            banks,
            windows,
            material,
            words: input.words,
            driver_patch: input.launch.driver_patch(),
            patch_first_group: matches!(
                input.launch,
                Launch::MeshIndirect {
                    first_in_root: true,
                    ..
                }
            ),
            resident: Default::default(),
            witnesses: selected.witnesses,
        });
        let captured = Captured::new(recipe.clone(), Some(cache_key));
        let witnesses = recipe.witnesses.clone();
        recipes.install(
            source,
            Entry {
                _source: input.source.clone(),
                bindings: Arc::clone(input.bindings),
                ubo_inputs,
                launch: input.launch,
                graphics: input.graphics.cloned(),
                descriptor_pools,
                descriptor_usage,
                words: input.words,
                _artifact: recipe.artifact.clone(),
                recipe: DescriptorCached::new(
                    recipe,
                    &*witnesses,
                    directory.resources.descriptor_scope(),
                ),
            },
            &mut self.recipe_history,
            self.requests,
        );
        captured.recipe.material.admit_inputs(device)?;
        Ok(captured)
    }
}
