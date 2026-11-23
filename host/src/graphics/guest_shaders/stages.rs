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
mod selection;
mod template;
mod totals;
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

pub(super) struct Recipe {
    pub layout: nvn::DescriptorLayout,
    pub runtime_directory: bool,
    pub source: Arc<n::Source>,
    pub artifact: Arc<n::Artifact>,
    pub graphics_request: Option<[u8; 32]>,
    pub rate_selector: nvn::graphics::rate_palette::Selector,
    pub operands: resident::Operands,
    pub pointer_witness: Option<Arc<crate::graphics::guest_memory::PointerWitness>>,
    pub material: Arc<resident::Material>,
    pub words: RootWords,
    pub driver_patch: Option<(u64, u64)>,
    pub patch_first_group: bool,
    pub resident: std::sync::Mutex<resident::Publication>,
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
    templates: template::Registry,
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
        self.requested(compilation, stable)?;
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
        let selected = self.select_material(
            input.source,
            &analysis,
            descriptor_usage,
            words,
            directory,
            device.caps(),
            None,
        )?;
        let cache_key = selected.cache_key.clone();
        let material = selected.material.clone();
        let (readonly_constant_banks, qualified_constant_domain) =
            banks.native_constant_policy(input.launch, &analysis, device.caps());
        let (artifact, link) = material.executable(
            compilation,
            input.source,
            input.graphics,
            readonly_constant_banks,
            qualified_constant_domain,
            device.caps(),
        )?;
        let pointer = roots::indexed::append(
            &tables,
            &banks,
            input.source,
            input.launch,
            directory.resources,
            &mut self.pointers,
            &windows,
            device.trace_fault_source(&input.source.identity()),
        )?;
        windows.extend(pointer.windows);

        let recipe = Arc::new(Recipe {
            layout: link.layout.clone(),
            runtime_directory: link.runtime_directory,
            pointer_witness: pointer.witness,
            source: Arc::clone(input.source),
            artifact,
            graphics_request: link.graphics_request,
            rate_selector: link.rate_selector,
            operands: resident::Operands::capture(None, banks, windows, hints, 0),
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
            witnesses: selected.witnesses.clone(),
        });
        let captured = Captured::new(recipe.clone(), Some(cache_key));
        let witnesses = recipe.witnesses.clone();
        self.entries[info.stage.native_index()].install(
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
