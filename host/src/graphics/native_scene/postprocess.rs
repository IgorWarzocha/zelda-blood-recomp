//! Fork only the original, exact postprocess lineage. The canonical branch
//! still executes its stores and ordering. The companion's private images and
//! compaction cannot overwrite guest data before the final full-canvas writer.
use super::{
    BootFault, ImageKey,
    buffers::{Compaction, Dispatch, Prelude},
    fault,
};
use crate::graphics::guest_shaders::{SceneCompaction, SceneImage, ScenePatch, StagePacket};
use nvn::{
    DescriptorValue, Device, Pipeline, Recording, Surface, TextureInfo, TextureRegion, TextureView,
    TextureViewInfo, abi as vk,
    scene::{SceneFrame, whole_2d_extent},
};
use shader::{
    native::ScenePostprocessStage as Stage,
    scene::{Parameters, parameters as scene_parameters},
};
use std::{
    collections::{BTreeMap, btree_map::Entry},
    sync::{Arc, Mutex},
};

#[derive(Default)]
pub(super) struct Lineage {
    images: BTreeMap<ImageKey, Arc<Private>>,
    outputs: [Option<Arc<Private>>; 3],
    compact: Option<Compaction>,
    parameters: [Option<ParameterProof>; 4],
}

struct ParameterProof {
    packet: Arc<StagePacket>,
    groups: [u32; 3],
    plan: Parameters,
}

#[derive(Eq, PartialEq, Ord, PartialOrd)]
struct ViewKey {
    format: i32,
    usage: u32,
    swizzle: [i32; 4],
}

struct Private {
    surface: Surface,
    format: vk::Format,
    alias: Option<vk::Format>,
    views: Mutex<BTreeMap<ViewKey, TextureView>>,
}

pub(crate) struct Compute {
    stage: Stage,
    words: Vec<(usize, u32)>,
    compaction: Option<Arc<SceneCompaction>>,
    replacements: Vec<SceneImage>,
    dispatch: Dispatch,
    prelude: Prelude,
    initialize: Option<(Surface, TextureRegion)>,
    pub canvas: Option<Surface>,
}

impl Lineage {
    pub(super) fn reset(&mut self) {
        // A new frame has no original ancestry. Reuse allocations only in
        // the slot whose actual companion consumer retired at begin().
        self.images.clear();
    }

    pub(super) fn composite(&mut self, key: ImageKey, surface: Surface) -> Result<(), BootFault> {
        if self
            .images
            .insert(
                key,
                Arc::new(Private {
                    surface,
                    format: vk::Format::B10G11R11_UFLOAT_PACK32,
                    alias: None,
                    views: Default::default(),
                }),
            )
            .is_some()
        {
            return Err(fault(
                "FSR composite publishes an existing companion identity",
            ));
        }
        Ok(())
    }

    pub(super) fn prepare(
        &mut self,
        device: &mut Device,
        frame: &SceneFrame,
        stage: Stage,
        packet: &Arc<StagePacket>,
        original: Dispatch,
        image_key: impl Fn(&TextureView) -> Result<Option<ImageKey>, BootFault>,
    ) -> Result<Compute, BootFault> {
        use Stage::*;
        let input = frame.input_extent();
        let full = frame.output_extent();
        let (index, required_input, output, format, alias) = match stage {
            TileClassify => (
                0,
                quarter(input),
                quarter(full),
                vk::Format::R16G16_UINT,
                None,
            ),
            TileResolve => (
                1,
                input,
                full,
                vk::Format::R32_UINT,
                Some(vk::Format::R8G8B8A8_UNORM),
            ),
            Pack => (
                2,
                input,
                full,
                vk::Format::R32_UINT,
                Some(vk::Format::E5B9G9R9_UFLOAT_PACK32),
            ),
            Neural => (3, full, full, vk::Format::B10G11R11_UFLOAT_PACK32, None),
            Composite => return Err(fault("composite is not a compute companion")),
        };
        let (groups, indirect) = match original {
            Dispatch::Direct(groups) if stage != TileResolve => (groups, None),
            Dispatch::Indirect(args) if stage == TileResolve => ([0; 3], Some(args)),
            _ => return Err(fault("original FSR postprocess dispatch kind changed")),
        };
        let expected = match stage {
            TileClassify => Some([input[0].div_ceil(32), input[1].div_ceil(24), 1]),
            Pack => Some([input[0].div_ceil(16), input[1].div_ceil(16), 1]),
            _ => None,
        };
        if expected.is_some_and(|count| count != groups) {
            return Err(fault(
                "original FSR dispatch no longer covers its scene tiles",
            ));
        }
        let cache = &mut self.parameters[index];
        if cache
            .as_ref()
            .is_none_or(|proof| !Arc::ptr_eq(&proof.packet, packet) || proof.groups != groups)
        {
            let driver = packet.scene_driver()?;
            let plan = scene_parameters(stage, |at| driver.word(at), input, full, full, groups)
                .map_err(fault)?;
            *cache = Some(ParameterProof {
                packet: packet.clone(),
                groups,
                plan,
            });
        }
        let params = &cache.as_ref().expect("qualified scene root transform").plan;
        let mut words = params.words.clone();
        let groups = params.groups.unwrap_or(groups);
        let mut writer = None;
        let mut replacements = Vec::new();
        for item in packet.descriptors() {
            let view = match &item.value {
                DescriptorValue::Texture(image) | DescriptorValue::Combined(image, _) => image,
                _ => continue,
            };
            if item.write {
                if writer.replace((item, view)).is_some() {
                    return Err(fault("original FSR postprocess has multiple image writers"));
                }
                continue;
            }
            // Unrelated LUTs remain bound. A source that actually depends on
            // our preceding companion must carry its exact original identity.
            let Some(key) = image_key(view)? else {
                continue;
            };
            if let Some(private) = self.images.get(&key) {
                if !view.info().usage.contains(vk::ImageUsageFlags::SAMPLED) {
                    return Err(fault(
                        "FSR companion predecessor occurs as a non-sampled view",
                    ));
                }
                replacements.push(SceneImage {
                    binding: item.binding,
                    element: item.element,
                    view: private.view(device, view.info())?,
                });
            }
        }
        if replacements.len() != if stage == Pack { 2 } else { 1 } {
            return Err(fault(
                "original FSR postprocess lost its preceding companion lineage",
            ));
        }
        let (item, writable) =
            writer.ok_or_else(|| fault("FSR stage has no original image writer"))?;
        if whole_2d_extent(writable).map_err(fault)? != required_input
            || writable.info().format != format
            || writable.info().aspects != vk::ImageAspectFlags::COLOR
            || !writable.info().usage.contains(vk::ImageUsageFlags::STORAGE)
        {
            return Err(fault("FSR original writer format or image domain changed"));
        }
        let writer_key = image_key(writable)?
            .ok_or_else(|| fault("FSR original writer lacks a backing receipt"))?;
        let clear = matches!(stage, TileClassify | TileResolve);
        let mut initialize = None;
        let canvas = if stage == Neural {
            Some(writable.surface().clone())
        } else {
            let cached = &mut self.outputs[index];
            let private = match cached {
                Some(private) => private.clone(),
                slot => slot
                    .insert(Arc::new(Private::new(
                        device, format, alias, output, clear,
                    )?))
                    .clone(),
            };
            if clear {
                // Original main+14e3660 clears both full domains with four
                // zero words and all channels enabled. Resolve reduces into
                // that value; the classifier map has no full-store proof.
                // Renew the contents even when borrowing a retired slot.
                initialize = Some((
                    private.surface.clone(),
                    TextureRegion {
                        level: 0,
                        layer: 0,
                        aspects: vk::ImageAspectFlags::COLOR,
                        offset: [0; 3],
                        extent: [output[0], output[1], 1],
                    },
                ));
            }
            replacements.push(SceneImage {
                binding: item.binding,
                element: item.element,
                view: private.view(device, writable.info())?,
            });
            // Resolve all old reads first: Pack can replace a prior alias
            // while still consuming the original preceding sampled lineage.
            self.images.insert(writer_key, private);
            None
        };
        if stage == TileClassify
            && self
                .compact
                .as_ref()
                .is_none_or(|compaction| !compaction.matches(groups))
        {
            self.compact = Some(Compaction::new(device, groups)?);
        }
        let (compaction, prelude, dispatch) = if matches!(stage, TileClassify | TileResolve) {
            let compact = self
                .compact
                .as_ref()
                .ok_or_else(|| fault("FSR private tile list is absent"))?;
            let directory = compact.roots(stage == TileClassify, &mut words).clone();
            let (prelude, dispatch) = if let Some(args) = indirect {
                compact.indirect(args)?
            } else {
                (compact.reset()?, Dispatch::Direct(groups))
            };
            (Some(directory), prelude, dispatch)
        } else {
            (None, Prelude::None, Dispatch::Direct(groups))
        };
        Ok(Compute {
            stage,
            words,
            compaction,
            replacements,
            dispatch,
            prelude,
            initialize,
            canvas,
        })
    }
}

impl Compute {
    pub(super) fn nominate_lineage(
        &self,
        trace: &nvn::scene::PostprocessLineage,
        original: &StagePacket,
    ) {
        if let Some(replacement) = self.replacements.iter().find(|replacement| {
            original.descriptors().iter().any(|d| {
                d.write && d.binding == replacement.binding && d.element == replacement.element
            })
        }) {
            trace.watch(
                super::lineage::companion_product(self.stage),
                Some(replacement.view.surface()),
                Vec::new(),
            );
        }
        if self.stage == Stage::TileClassify
            && let Some(compaction) = &self.compaction
        {
            for (name, span) in ["companion_tile_list", "companion_tile_counter"]
                .into_iter()
                .zip(compaction.operands())
            {
                trace.watch_private(name, span);
            }
        }
        if let Dispatch::Indirect(args) = &self.dispatch {
            trace.watch_private("companion_resolve_indirect", args);
        }
    }

    /// Record after the original stage. The fork uses that stage's actual
    /// immutable roots and unchanged pipeline, not a hand-built substitute.
    pub(crate) fn encode(
        &self,
        device: &Device,
        recording: &mut Recording,
        original: &StagePacket,
        pipeline: &Pipeline,
    ) -> Result<(), BootFault> {
        let groups = match &self.dispatch {
            Dispatch::Direct(groups) => Some(*groups),
            _ => None,
        };
        let fork = original.fork_scene(
            device,
            ScenePatch {
                stage: self.stage,
                words: &self.words,
                compaction: self.compaction.as_deref(),
                images: &self.replacements,
                groups,
                canonical_output: self.canvas.is_some(),
            },
        )?;
        device
            .record(recording, |r| {
                if let Some((surface, region)) = &self.initialize {
                    r.clear_texture(
                        surface,
                        *region,
                        vk::ClearValue {
                            color: vk::ClearColorValue { uint32: [0; 4] },
                        },
                    )?;
                }
                self.prelude.encode(r)?;
                match &self.dispatch {
                    Dispatch::Direct(groups) => r.dispatch(pipeline, &fork, *groups),
                    Dispatch::Indirect(args) => r.dispatch_indirect(pipeline, &fork, args),
                }
            })
            .map_err(fault)
    }
}

impl Private {
    fn new(
        device: &mut Device,
        format: vk::Format,
        alias: Option<vk::Format>,
        [width, height]: [u32; 2],
        clear: bool,
    ) -> Result<Self, BootFault> {
        let flags = if alias.is_some() {
            vk::ImageCreateFlags::MUTABLE_FORMAT | vk::ImageCreateFlags::EXTENDED_USAGE
        } else {
            vk::ImageCreateFlags::empty()
        };
        let mut usage = vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::STORAGE;
        if clear {
            usage |= vk::ImageUsageFlags::TRANSFER_DST;
        }
        let surface = device
            .create_texture(TextureInfo {
                format,
                kind: vk::ImageType::TYPE_2D,
                extent: [width, height, 1],
                levels: 1,
                layers: 1,
                samples: 1,
                flags,
                usage,
            })
            .map_err(fault)?;
        Ok(Self {
            surface,
            format,
            alias,
            views: Default::default(),
        })
    }

    fn view(&self, device: &Device, view: &TextureViewInfo) -> Result<TextureView, BootFault> {
        if (view.format != self.format && Some(view.format) != self.alias)
            || view.kind != vk::ImageViewType::TYPE_2D
            || view.aspects != vk::ImageAspectFlags::COLOR
            || view.levels != (0..1)
            || view.layers != (0..1)
        {
            return Err(fault(
                "FSR companion cannot substitute that original format or subresource",
            ));
        }
        let mut views = self
            .views
            .lock()
            .map_err(|_| fault("FSR view cache poisoned"))?;
        let key = ViewKey {
            format: view.format.as_raw(),
            usage: view.usage.as_raw(),
            swizzle: view.swizzle.map(|component| component.as_raw()),
        };
        Ok(match views.entry(key) {
            Entry::Occupied(entry) => entry.get().clone(),
            Entry::Vacant(entry) => entry
                .insert(
                    device
                        .texture_view(&self.surface, view.clone())
                        .map_err(fault)?,
                )
                .clone(),
        })
    }
}

fn quarter([width, height]: [u32; 2]) -> [u32; 2] {
    [width.div_ceil(4), height.div_ceil(4)]
}
