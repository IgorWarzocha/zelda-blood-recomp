//! Assemble and record one native graphics draw directly onto `DirectRecorder`.
mod geometry;
mod pipelines;
mod rate;

use super::{
    BootFault,
    attachments::Attachments,
    draw_args::Draw,
    fault,
    graphics::{GraphicsRead, Stream},
    raster,
    state_objects::COLOR,
    vertices::Vertices,
};
use crate::graphics::{
    guest_memory::Resources,
    guest_shaders::{GraphicsInterface, Launch, StagePacket},
    native_backend::{DeviceModes, Preparation as Device},
    native_scene::Marker,
};
use nvn::{BindingLayout, Pipeline, SamplePolicy, ShaderPacket, abi as vk, direct::DirectRecorder};
use platform::fast_hash::FastHashMap;
use std::{
    collections::HashMap,
    sync::{Arc, OnceLock, RwLock},
};

pub(in crate::graphics::guest_commands) use geometry::{
    Geometry, OriginOperands, collect_indirect_patches,
};
pub(in crate::graphics) use pipelines::AuthoredTarget;
pub(in crate::graphics::guest_commands) use pipelines::Demand;
pub(in crate::graphics::guest_commands) use pipelines::StageSet;
pub(in crate::graphics::guest_commands) use rate::Rates;

#[derive(Default)]
pub(super) struct Cache {
    pub(super) pipelines: pipelines::Cache,
    vertex_layouts: RwLock<FastHashMap<VertexKey, Arc<VertexLayout>>>,
    fragment_interfaces: RwLock<HashMap<(Arc<[vk::Format]>, bool), Arc<GraphicsInterface>>>,
}

impl Cache {
    pub(super) fn cancel_preparation(&self) {
        self.pipelines.cancel();
    }

    pub(super) fn demand(&self) -> Demand {
        self.pipelines.demand()
    }

    pub(super) fn fragment_interface<'a>(
        &self,
        targets: &'a Attachments,
        alpha_test: bool,
    ) -> &'a Arc<GraphicsInterface> {
        targets.fragment_interface(alpha_test, || {
            let key = (targets.formats.clone(), alpha_test);
            if let Some(hit) = self.fragment_interfaces.read().unwrap().get(&key).cloned() {
                return hit;
            }
            self.fragment_interfaces
                .write()
                .unwrap()
                .entry(key)
                .or_insert_with(|| {
                    let mut interface = GraphicsInterface {
                        alpha_test,
                        ..GraphicsInterface::default()
                    };
                    interface.color_formats(targets.formats.iter().copied());
                    Arc::new(interface)
                })
                .clone()
        })
    }
}

#[derive(Clone, Copy, Eq, PartialEq, Hash)]
pub(in crate::graphics::guest_commands) struct VertexKey {
    attributes: [u32; 16],
    streams: [Stream; 16],
}

pub(in crate::graphics::guest_commands) struct VertexLayout {
    pub(super) key: VertexKey,
    vertices: Vertices,
    pub(super) interface: Arc<GraphicsInterface>,
    fetch: OnceLock<Arc<pipelines::Fetch>>,
    vertex_input: Option<Arc<nvn::VertexInput>>,
}

impl VertexLayout {
    fn fetch(&self) -> &Arc<pipelines::Fetch> {
        self.fetch.get_or_init(|| {
            Arc::new(pipelines::Fetch::new(
                &self.vertices.bindings,
                &self.vertices.attributes,
            ))
        })
    }
}

pub(super) struct Assembly {
    selector: nvn::graphics::rate_palette::Selector,
    stages: StageSet<Arc<StagePacket>>,
    packet: ShaderPacket,
    schema: Arc<[BindingLayout]>,
}

const COMBINATION_CACHE_LEN: usize = 64;

#[derive(Clone)]
struct CachedCombination {
    ptrs: [usize; 4],
    caps_ptr: usize,
    schema: Arc<[BindingLayout]>,
}

thread_local! {
    static COMBINATION_CACHE: std::cell::RefCell<[Option<CachedCombination>; COMBINATION_CACHE_LEN]> =
        const { std::cell::RefCell::new([const { None }; COMBINATION_CACHE_LEN]) };
}

fn cached_graphics_combination(
    stages: &StageSet<Arc<StagePacket>>,
    caps: &nvn::GpuCaps,
) -> Arc<[BindingLayout]> {
    let ptrs = [
        stages[0].as_ref().map_or(0, |s| Arc::as_ptr(&s.layout) as *const () as usize),
        stages[1].as_ref().map_or(0, |s| Arc::as_ptr(&s.layout) as *const () as usize),
        stages[2].as_ref().map_or(0, |s| Arc::as_ptr(&s.layout) as *const () as usize),
        stages[3].as_ref().map_or(0, |s| Arc::as_ptr(&s.layout) as *const () as usize),
    ];
    let caps_ptr = caps as *const nvn::GpuCaps as usize;
    let h = ptrs[0]
        .wrapping_mul(0x517c_c1b7_2722_0a95)
        ^ ptrs[1].wrapping_mul(0x9e37_79b9_7f4a_7c15)
        ^ ptrs[2].wrapping_mul(0xcbf2_9ce4_8422_2325)
        ^ ptrs[3].wrapping_mul(0x1000_0000_01b3)
        ^ caps_ptr;
    let slot = (h ^ (h >> 16)) & (COMBINATION_CACHE_LEN - 1);
    COMBINATION_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        if let Some(hit) = &cache[slot]
            && hit.ptrs == ptrs
            && hit.caps_ptr == caps_ptr
        {
            return hit.schema.clone();
        }
        let schema = nvn::BindingLayout::graphics_combination(
            stages
                .each_ref()
                .map(|stage| stage.as_ref().map(|stage| stage.layout.as_ref())),
            caps,
        );
        cache[slot] = Some(CachedCombination {
            ptrs,
            caps_ptr,
            schema: schema.clone(),
        });
        schema
    })
}

impl Assembly {
    pub(super) fn new(stages: StageSet<Arc<StagePacket>>, caps: &nvn::GpuCaps) -> Self {
        let schema = cached_graphics_combination(&stages, caps);
        let selector = rate::selector(&stages);
        let storage_images = if stages.iter().flatten().any(|s| !s.storage_images.is_empty()) {
            stages
                .iter()
                .flatten()
                .flat_map(|s| s.storage_images.iter().cloned())
                .collect()
        } else {
            smallvec::SmallVec::new()
        };
        let diagnostic_sources = if stages.iter().flatten().any(|s| s.diagnostic_source.is_some()) {
            Some(
                stages
                    .iter()
                    .flatten()
                    .filter_map(|s| s.diagnostic_source.as_deref().copied())
                    .collect(),
            )
        } else {
            None
        };
        let mut roots = [0; 8];
        let mut retained = smallvec::SmallVec::new();
        let mut storage_reads = false;
        for stage in stages.iter().flatten() {
            let slot = stage.artifact.stage.native_index();
            roots[slot] = stage.root;
            retained.extend(stage.retained.iter().cloned());
            storage_reads |= stage.storage_reads;
        }
        let global_writes = stages
            .iter()
            .flatten()
            .any(|s| s.artifact.interface.global_access & shader::native::ACCESS_WRITE != 0);
        let rate_palette_push = stages[3]
            .as_ref()
            .or(stages[0].as_ref())
            .is_some_and(|s| s.artifact.interface.writes_shading_rate);
        Self {
            selector,
            stages,
            packet: ShaderPacket {
                diagnostic_sources,
                roots,
                rate_palette_push,
                storage_images,
                global_writes,
                storage_reads,
                retained,
            },
            schema,
        }
    }
}

pub(super) struct PreparedDraw {
    pub pipeline: Pipeline,
    pub packet: ShaderPacket,
    pub draw: nvn::Draw,
    pub targets: smallvec::SmallVec<[u64; 10]>,
    pub rate_id: u64,
    pub patches: smallvec::SmallVec<[(nvn::PhysicalSlice, nvn::PhysicalSlice, u64); 2]>,
    pub read_guest_ranges: smallvec::SmallVec<[(u64, u64); 8]>,
    pub origin: Option<Box<Marker>>,
    pub composite: Option<Box<Marker>>,
}

fn draw_target_ids(draw: &nvn::Draw) -> smallvec::SmallVec<[u64; 10]> {
    let mut ids = smallvec::SmallVec::new();
    for color in draw.colors.iter().flatten() {
        ids.push(color.surface().identity());
    }
    if let Some(depth) = &draw.depth {
        ids.push(depth.surface().identity());
    }
    if let Some(stencil) = &draw.stencil
        && draw
            .depth
            .as_ref()
            .is_none_or(|d| d.surface().identity() != stencil.surface().identity())
    {
        ids.push(stencil.surface().identity());
    }
    ids
}

impl Cache {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn prepare_draw(
        &self,
        geometry: Geometry,
        stages: StageSet<Arc<StagePacket>>,
        graphics: &dyn GraphicsRead,
        origin: Option<OriginOperands<'_>>,
        modes: DeviceModes,
        read_owners: &crate::graphics::guest_memory::ReadOwners,
        device: &nvn::Preparation,
        scene_enabled: bool,
        rates: &mut Rates,
    ) -> Result<PreparedDraw, BootFault> {
        let Geometry {
            next: _,
            topology,
            attachments,
            area,
            extent,
            inputs,
            args,
            index,
            mesh_words,
        } = geometry;
        let mut assembly = Assembly::new(stages, device.caps());
        let restart = if let Some(index_value) = graphics.restart().flatten() {
            let expected = match index.as_ref().map(|(_, format)| *format) {
                Some(vk::IndexType::UINT8_EXT) => u8::MAX.into(),
                Some(vk::IndexType::UINT16) => u16::MAX.into(),
                Some(vk::IndexType::UINT32) => u32::MAX,
                _ => 0,
            };
            if index.is_some() && index_value != expected {
                return Err(fault(
                    "NVN non-fixed primitive restart requires index conversion",
                ));
            }
            index.is_some()
        } else {
            false
        };
        let (primitive, rate) = rates.prepare(
            device,
            graphics,
            &assembly,
            attachments.samples,
            extent,
            !modes.upper_left,
        )?;
        assembly.packet.roots[shader::native::RATE_PALETTE_SLOT] = primitive.packed;
        let pipeline = self.pipelines.live(
            device,
            graphics,
            modes,
            topology,
            restart,
            &inputs,
            &attachments,
            &assembly,
            scene_enabled,
            primitive.op,
        )?;
        let (viewport, scissor) = raster::viewport_and_scissor(graphics, extent, modes.upper_left)?;
        let vertices = inputs.vertices.resolve(graphics, device)?;
        let raster_topology = match &assembly.stages[3] {
            Some(mesh) => pipelines::mesh_primitive(&mesh.artifact)?,
            None => topology,
        };
        let fragment_mask = assembly.stages[1]
            .as_ref()
            .map_or(0, |s| s.artifact.program.fragment_mask);
        let provoking_vertex_last = assembly.stages[3].is_none()
            && assembly.stages[1]
                .as_ref()
                .is_some_and(|s| s.artifact.interface.inputs.iter().any(|i| i.flat));
        let raster_values = raster::values(
            graphics,
            topology,
            raster_topology,
            restart,
            attachments.samples,
            &attachments.formats,
            fragment_mask,
            attachments.depth_format,
            attachments.stencil_format,
            provoking_vertex_last,
            modes.negative_one_to_one,
        )?;
        let draw = nvn::Draw {
            rate,
            colors: attachments.colors.clone(),
            depth: attachments.depth.clone(),
            stencil: attachments.stencil.clone(),
            area,
            viewport,
            scissor,
            raster_values: Some(raster_values),
            index,
            vertices,
            vertex_input: inputs.vertex_input.clone(),
            args,
        };
        let origin = if scene_enabled
            && assembly.stages[1]
                .as_ref()
                .is_some_and(|stage| stage.scene_origin_reader())
        {
            let origin = origin
                .ok_or_else(|| fault("scene reader invocation lost its original operands"))?;
            Marker::origin(
                device,
                read_owners,
                &draw,
                origin.texture,
                origin.camera,
                origin.directory,
                modes,
            )?
            .map(Box::new)
        } else {
            None
        };
        let composite = if origin.is_none() && pipeline.composite {
            let effects = crate::graphics::native_scene::Effects::from_dynamic(
                &raster_values,
                attachments.formats.len(),
                assembly.packet.global_writes,
            );
            Some(Box::new(Marker::Composite {
                draw: Box::new(draw.clone()),
                shaders: assembly.packet.clone(),
                fragment: assembly.stages[1]
                    .clone()
                    .ok_or_else(|| fault("FSR composite missing fragment stage"))?,
                pipeline: pipeline.original.clone(),
                effects,
            }))
        } else {
            None
        };
        let patches = collect_indirect_patches(
            &draw.args,
            &assembly.stages,
            mesh_words.as_ref(),
        )
        .map_err(fault)?;
        pipeline.original.validate_draw(&draw).map_err(fault)?;
        let targets = draw_target_ids(&draw);
        let rate_id = draw
            .rate
            .as_ref()
            .map_or(0, |r| r.source().surface().identity());
        Ok(PreparedDraw {
            pipeline: pipeline.original,
            packet: assembly.packet,
            draw,
            targets,
            rate_id,
            patches,
            read_guest_ranges: smallvec::SmallVec::new(),
            origin,
            composite,
        })
    }

    pub(super) fn encode_draw(
        prepared: &PreparedDraw,
        aliases: &crate::graphics::guest_memory::aliases::Registry,
        recorder: &mut DirectRecorder<'_>,
        sample_policy: SamplePolicy,
        patches_hoisted: bool,
        same_targets_as_prev: bool,
    ) -> Result<(), BootFault> {
        let can_skip_aliases = same_targets_as_prev
            && prepared.packet.storage_images.is_empty()
            && !aliases.has_pending_direct();
        if !can_skip_aliases {
            let mut active_targets: smallvec::SmallVec<[u64; 10]> = smallvec::SmallVec::new();
            for color in prepared.draw.colors.iter().flatten() {
                let s = color.surface();
                active_targets.push(s.identity());
                aliases.prepare_image_use(recorder, s, false)?;
            }
            if let Some(depth) = &prepared.draw.depth {
                let s = depth.surface();
                active_targets.push(s.identity());
                aliases.prepare_image_use(recorder, s, false)?;
            }
            if let Some(stencil) = &prepared.draw.stencil
                && prepared
                    .draw
                    .depth
                    .as_ref()
                    .is_none_or(|d| d.surface().identity() != stencil.surface().identity())
            {
                let s = stencil.surface();
                active_targets.push(s.identity());
                aliases.prepare_image_use(recorder, s, false)?;
            }
            if let Some(rate) = &prepared.draw.rate {
                aliases.prepare_image_use(recorder, rate.source().surface(), false)?;
            }
            for image in &prepared.packet.storage_images {
                aliases.prepare_image_use(recorder, image.view.surface(), false)?;
            }
            aliases.flush_direct_uses(recorder, &active_targets)?;
        }
        if !patches_hoisted {
            for (src, dst, len) in &prepared.patches {
                recorder.patch_draw_operand(src, dst, *len).map_err(fault)?;
            }
        }
        recorder
            .draw_validated(&prepared.pipeline, &prepared.packet, &prepared.draw, sample_policy)
            .map_err(fault)?;
        if !can_skip_aliases {
            for color in prepared.draw.colors.iter().flatten() {
                aliases.note_image_write(color.surface());
            }
            if let Some(depth) = &prepared.draw.depth {
                aliases.note_image_write(depth.surface());
            }
            if let Some(stencil) = &prepared.draw.stencil
                && prepared
                    .draw
                    .depth
                    .as_ref()
                    .is_none_or(|d| d.surface().identity() != stencil.surface().identity())
            {
                aliases.note_image_write(stencil.surface());
            }
            for image in &prepared.packet.storage_images {
                if image.write {
                    aliases.note_image_write(image.view.surface());
                }
            }
        }
        Ok(())
    }
}
