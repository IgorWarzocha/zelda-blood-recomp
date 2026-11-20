//! Install source/binding recipes once per unchanged queue-state witness.
use super::{
    descriptors::Descriptors,
    pools::{CheckedView, Pools},
    resident::{StableCache, StagePacket},
    roots::Window,
    *,
};
use crate::graphics::guest_memory::{DescriptorCached, DescriptorStamp, DescriptorWitness};
use std::collections::VecDeque;

const STAGE_RECIPES: usize = 8;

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
    pub resident: Option<(u64, Arc<StagePacket>)>,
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
    source: Arc<n::Source>,
    bindings: Arc<Bindings>,
    launch: Launch,
    graphics: Option<Arc<GraphicsInterface>>,
    descriptor_witness: [[u64; 3]; 2],
    descriptor_usage: [bool; 2],
    words: RootWords,
    // Executables can survive descriptor revisions; only the resource recipe
    // is revoked. Compilation's weak index can still reuse this artifact.
    _artifact: Arc<n::Artifact>,
    recipe: DescriptorCached<Box<Recipe>>,
}

struct Selection {
    source: Arc<n::Source>,
    directories: [[u64; 3]; 2],
    words: Vec<Option<u32>>,
    material: DescriptorCached<Arc<resident::Material>>,
}

#[derive(Default)]
pub(super) struct Cache {
    entries: [VecDeque<Entry>; n::STAGE_COUNT],
    selections: [VecDeque<Selection>; n::STAGE_COUNT],
    pointers: crate::graphics::guest_memory::PointerHistory,
    material_hits: u64,
    material_builds: u64,
}

impl Cache {
    pub fn prepare(
        &mut self,
        compilation: &mut Compilation,
        input: StageRequest<'_>,
        directory: &Pools<'_>,
        stable: &mut StableCache,
        device: &mut nvn::Device,
    ) -> Result<Arc<StagePacket>, BootFault> {
        let info = input.source.info().map_err(fault)?;
        let entries = &mut self.entries[info.stage.native_index()];
        let mut analyzed = None;
        let descriptor_usage = if let Some(entry) = entries
            .iter()
            .find(|entry| Arc::ptr_eq(&entry.source, input.source))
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
        let stamps = directory.stamps(descriptor_usage);
        let descriptor_witness = stamps
            .each_ref()
            .map(|stamp| stamp.as_ref().map_or([0; 3], DescriptorStamp::key));
        if let Some((hit, packet)) = entries.iter_mut().enumerate().find_map(|(i, entry)| {
            let matches = Arc::ptr_eq(&entry.source, input.source)
                && Arc::ptr_eq(&entry.bindings, input.bindings)
                && entry.launch == input.launch
                && entry.words == input.words
                && entry.graphics.as_ref().map(Arc::as_ptr) == input.graphics.map(Arc::as_ptr)
                && entry.descriptor_witness == descriptor_witness;
            if !matches {
                return None;
            }
            entry
                .recipe
                .with_mut(|recipe| {
                    recipe
                        .pointer_witness
                        .as_ref()
                        .is_none_or(|w| w.current(directory.resources))
                        .then(|| (i, recipe.packet(stable, device)))
                })
                .flatten()
        }) {
            let entry = entries.remove(hit).unwrap();
            entries.push_front(entry);
            return packet;
        }
        let witnesses = stamps.map(|stamp| stamp.map(|stamp| stamp.witness()));
        let analysis = match analyzed {
            Some(analysis) => analysis,
            None => input.source.analysis().map_err(fault)?,
        };
        let banks = Banks::new(info, input.bindings, input.launch, &analysis.constants)?;
        let words =
            Descriptors::<CheckedView>::handle_words(input.source, &analysis, &banks, input.launch);
        let selections = &mut self.selections[info.stage.native_index()];
        let material = if let Some((i, material)) =
            selections.iter_mut().enumerate().find_map(|(i, s)| {
                let matches = Arc::ptr_eq(&s.source, input.source)
                    && s.directories == descriptor_witness
                    && s.words == words;
                if !matches {
                    return None;
                }
                s.material.with_mut(|material| (i, material.clone()))
            }) {
            if !words.is_empty() {
                self.material_hits += 1;
                if self.material_hits.is_power_of_two() {
                    eprintln!(
                        "nvn: textured material selections reused={} built={}",
                        self.material_hits, self.material_builds
                    );
                }
            }
            let entry = selections.remove(i).unwrap();
            selections.push_front(entry);
            material
        } else {
            let descriptors =
                Descriptors::select(&analysis, &words, directory, device.caps().null_descriptor)?;
            self.material_builds += u64::from(!words.is_empty());
            let material = Arc::new(resident::Material::new(descriptors, &analysis, &words));
            selections.push_front(Selection {
                source: input.source.clone(),
                directories: descriptor_witness,
                words,
                material: DescriptorCached::new(material.clone(), witnesses.iter().flatten()),
            });
            selections.truncate(16);
            material
        };
        let mut specialization = n::Specialization::default();
        if let Some(graphics) = input.graphics {
            graphics.specialize(info.stage, &mut specialization);
        }
        material.descriptors.specialize(&mut specialization);
        let caps = device.caps();
        let specialization = super::startup::capability_spec(input.source, specialization, caps)?;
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
            &mut self.pointers,
            &mut windows,
            device.trace_fault_source(&input.source.identity()),
        )?;

        let mut recipe = Box::new(Recipe {
            layout: stage_layout(info.stage, &specialization),
            runtime_directory: specialization.runtime_image_directory(),
            pointer_witness,
            source: Arc::clone(input.source),
            artifact,
            graphics_request,
            hint_pointers: roots::hint_pointers(&analysis, &banks, input.source, input.launch),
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
            resident: None,
            witnesses: witnesses.into_iter().flatten().collect(),
        });
        let packet = recipe.packet(stable, device);
        let witnesses = recipe.witnesses.clone();
        entries.push_front(Entry {
            source: input.source.clone(),
            bindings: Arc::clone(input.bindings),
            launch: input.launch,
            graphics: input.graphics.cloned(),
            descriptor_witness,
            descriptor_usage,
            words: input.words,
            _artifact: recipe.artifact.clone(),
            recipe: DescriptorCached::new(recipe, &*witnesses),
        });
        if entries.len() > STAGE_RECIPES {
            entries.pop_back();
        }
        packet
    }
}
