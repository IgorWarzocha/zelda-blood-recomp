//! Install source/binding recipes once per unchanged queue-state witness.
use super::{
    descriptors::Descriptors,
    pools::{CheckedView, Pools},
    resident::StagePacket,
    roots::Window,
    *,
};
use crate::graphics::guest_memory::DescriptorWitness;
use std::collections::VecDeque;

const STAGE_RECIPES: usize = 8;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct RootWords {
    pub flags: u32,
    pub alpha_reference: u32,
    pub first_mesh_group: u32,
}

pub(super) struct Recipe<V> {
    pub source: Arc<n::Source>,
    pub artifact: Arc<n::Artifact>,
    pub graphics_request: Option<[u8; 32]>,
    pub banks: Banks,
    pub windows: Vec<Window>,
    pub pointer_witness: Option<Arc<crate::graphics::guest_memory::PointerWitness>>,
    pub hint_pointers: Vec<Option<u64>>,
    pub descriptors: Descriptors<V>,
    pub words: RootWords,
    pub driver_patch: Option<(u64, u64)>,
    pub patch_first_group: bool,
    pub resident: Option<(u64, Arc<StagePacket>)>,
    pub witnesses: Arc<[DescriptorWitness]>,
    descriptor_usage: [bool; 2],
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

struct Entry<V> {
    bindings: Arc<Bindings>,
    launch: Launch,
    graphics: Option<Arc<GraphicsInterface>>,
    descriptor_witness: [[u64; 3]; 2],
    recipe: Recipe<V>,
}

pub(super) struct Cache<V>(
    [VecDeque<Entry<V>>; n::STAGE_COUNT],
    crate::graphics::guest_memory::PointerHistory,
);

impl<V> Default for Cache<V> {
    fn default() -> Self {
        Self(std::array::from_fn(|_| VecDeque::new()), Default::default())
    }
}

impl Cache<CheckedView> {
    pub fn prepare(
        &mut self,
        compilation: &mut Compilation,
        input: StageRequest<'_>,
        directory: &Pools<'_>,
        caps: &nvn::GpuCaps,
    ) -> Result<&mut Recipe<CheckedView>, BootFault> {
        let info = input.source.info().map_err(fault)?;
        let entries = &mut self.0[info.stage.native_index()];
        let mut analyzed = None;
        let descriptor_usage = if let Some(entry) = entries
            .iter()
            .find(|entry| Arc::ptr_eq(&entry.recipe.source, input.source))
        {
            entry.recipe.descriptor_usage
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
        let witnesses = directory.witnesses(descriptor_usage);
        let descriptor_witness = witnesses
            .each_ref()
            .map(|witness| witness.as_ref().map_or([0; 3], DescriptorWitness::key));
        if let Some(hit) = entries.iter().position(|entry| {
            Arc::ptr_eq(&entry.recipe.source, input.source)
                && Arc::ptr_eq(&entry.bindings, input.bindings)
                && entry.launch == input.launch
                && entry.recipe.words == input.words
                && entry.graphics.as_ref().map(Arc::as_ptr) == input.graphics.map(Arc::as_ptr)
                && entry.descriptor_witness == descriptor_witness
                && entry
                    .recipe
                    .pointer_witness
                    .as_ref()
                    .is_none_or(|w| w.current(directory.resources))
        }) {
            let entry = entries.remove(hit).unwrap();
            entries.push_front(entry);
            return Ok(&mut entries.front_mut().unwrap().recipe);
        }
        let analysis = match analyzed {
            Some(analysis) => analysis,
            None => input.source.analysis().map_err(fault)?,
        };
        let banks = Banks::new(info, input.bindings, input.launch, &analysis.constants)?;
        let descriptors = Descriptors::select(
            input.source,
            &analysis,
            &banks,
            input.launch,
            directory,
            caps.null_descriptor,
        )?;
        let mut specialization =
            super::startup::capability_spec(input.source, Default::default(), caps)?;
        if let Some(graphics) = input.graphics {
            graphics.specialize(info.stage, &mut specialization);
        }
        descriptors.specialize(&mut specialization);
        let graphics_request = (info.stage != n::Stage::Compute && !specialization.fault_capture)
            .then(|| n::GraphicsRequest::key(input.source.identity(), &specialization));
        let artifact = compilation.compile(input.source, &specialization, caps)?;
        let mut windows = roots::windows(
            &analysis,
            input.bindings,
            &banks,
            input.source,
            input.launch,
        );
        let pointer_witness = roots::indexed::append(
            &analysis,
            &banks,
            input.source,
            input.launch,
            directory.resources,
            &mut self.1,
            &mut windows,
        )?;

        let recipe = Recipe {
            pointer_witness,
            source: Arc::clone(input.source),
            artifact,
            graphics_request,
            hint_pointers: roots::hint_pointers(&analysis, &banks, input.source, input.launch),
            banks,
            windows,
            descriptors,
            words: input.words,
            driver_patch: input.launch.driver_patch(),
            patch_first_group: matches!(
                input.launch,
                Launch::MeshIndirect {
                    first_in_root: true,
                    ..
                }
            ),
            resident: None,
            witnesses: witnesses.into_iter().flatten().collect(),
            descriptor_usage,
        };
        entries.push_front(Entry {
            bindings: Arc::clone(input.bindings),
            launch: input.launch,
            graphics: input.graphics.cloned(),
            descriptor_witness,
            recipe,
        });
        if entries.len() > STAGE_RECIPES {
            entries.pop_back();
        }
        Ok(&mut entries.front_mut().unwrap().recipe)
    }
}
