//! Assemble one native graphics launch from retained stage and target products.
mod arguments;
mod assembly {
    //! Carry original stage owners and current operands directly into the draw.
    use super::*;

    impl Assembly {
        pub(super) fn new(
            stages: pipelines::StageSet<Arc<StagePacket>>,
            caps: &nvn::GpuCaps,
        ) -> Self {
            let (layouts, schema) = nvn::DescriptorLayout::graphics_combination(
                stages
                    .each_ref()
                    .map(|stage| stage.as_ref().map(|stage| &stage.layout)),
                caps,
            );
            let selector = rate::selector(&stages);
            let mut material_owners = stages.iter().flatten().filter_map(|s| s.material.clone());
            let materials = std::array::from_fn(|_| material_owners.next());
            let null_checks = stages
                .iter()
                .flatten()
                .filter(|stage| !stage.null_checks.is_empty())
                .map(|stage| stage.null_checks.clone())
                .collect();
            let qualifiers = stages
                .iter()
                .flatten()
                .filter_map(|s| s.qualifier.clone())
                .collect();
            let sources = stages
                .iter()
                .flatten()
                .filter_map(|s| s.diagnostic_source.as_deref());
            let diagnostic_sources = sources.clone().next().map(|_| sources.copied().collect());
            let mut roots = [0; 8];
            let mut immutable_roots = Vec::new();
            let mut all_immutable = true;
            for stage in stages.iter().flatten() {
                let slot = stage.artifact.stage.native_index();
                roots[slot] = stage.root;
                immutable_roots.extend(
                    stage
                        .immutable_root
                        .iter()
                        .cloned()
                        .map(|root| (slot as u8, root)),
                );
                all_immutable &= stage.immutable_root.is_some();
            }
            let uses = nvn::ShaderInputs::stages(stages.each_ref().map(|stage| {
                stage
                    .as_ref()
                    .map_or_else(Default::default, |s| s.uses.clone())
            }));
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
                    null_checks,
                    rate_palette_push,
                    roots,
                    immutable_roots: if all_immutable {
                        immutable_roots.into()
                    } else {
                        Arc::default()
                    },
                    uses,
                    materials,
                    qualifiers,
                    global_writes,
                },
                layouts,
                schema,
            }
        }
    }
}
mod geometry;
use geometry::{Geometry, OriginOperands};
mod template;
pub(super) use template::{DrawInvocation, DrawSources, DrawTemplate};
mod pipelines;
pub(in crate::graphics) use pipelines::AuthoredTarget;
mod rate;
use super::{
    BootFault,
    attachments::Attachments,
    draw_args::{Command, Draw},
    fault,
    graphics::{GraphicsRead, Stream},
    raster,
    requirements::Requirements,
    state_objects::COLOR,
    vertices::Vertices,
};
use crate::graphics::{
    guest_memory::ReadResources as Resources,
    guest_shaders::{self, GraphicsInterface, Launch, RootWords, StagePacket},
    native_backend::{DeviceModes, Preparation as Device},
    native_scene::Marker,
};
use nvn::{BindingLayout, DrawArgs, Recording, ShaderPacket, abi as vk};
pub(in crate::graphics::guest_commands) use pipelines::Demand;
use platform::fast_hash::FastHashMap;
pub(super) use rate::Rates;
use std::{
    collections::HashMap,
    sync::{Arc, OnceLock, RwLock},
};

#[derive(Default)]
pub(super) struct Cache {
    pipelines: pipelines::Cache,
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

    fn fragment_interface<'a>(
        &self,
        targets: &'a Attachments,
        alpha_test: bool,
    ) -> &'a Arc<GraphicsInterface> {
        // One nomination per original targets owner, not per draw or per
        // vertex/fragment pairing. Distinct target objects share equivalent IO.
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
struct VertexKey {
    attributes: [u32; 16],
    streams: [Stream; 16],
}

struct VertexLayout {
    key: VertexKey,
    vertices: Vertices,
    interface: Arc<GraphicsInterface>,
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

struct Assembly {
    selector: nvn::graphics::rate_palette::Selector,
    stages: pipelines::StageSet<Arc<StagePacket>>,
    packet: ShaderPacket,
    layouts: nvn::DescriptorLayout,
    schema: Arc<[BindingLayout]>,
}

pub(super) enum SceneDraw {
    Before {
        marker: Arc<Marker>,
        draw: Recording,
    },
    After(Arc<Marker>),
    Deferred {
        draw: Recording,
        after: Option<Arc<Marker>>,
    },
}

impl Cache {
    #[allow(clippy::too_many_arguments)]
    fn record_ready(
        &self,
        geometry: Geometry,
        stages: pipelines::StageSet<Arc<StagePacket>>,
        graphics: &dyn GraphicsRead,
        sources: [Option<&Arc<shader::native::Source>>; 2],
        origin: Option<OriginOperands<'_>>,
        template: &DrawTemplate,
        modes: DeviceModes,
        resources: &Resources,
        device: &mut Device,
        recording: &mut Recording,
        requirements: &mut Requirements,
        scene_enabled: bool,
        samples: Option<&nvn::Samples>,
        rates: &mut rate::Rates,
    ) -> Result<Option<SceneDraw>, BootFault> {
        let Geometry {
            next,
            topology,
            attachments,
            area,
            extent,
            inputs,
            args,
            index,
            mesh_words,
        } = geometry;
        for packet in stages.iter().flatten() {
            requirements.bind(packet.descriptor_witnesses())?;
            requirements.holes(&packet.holes);
        }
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
        let mut retained_pipeline = template.state.lock().unwrap();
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
            Some(&mut retained_pipeline.pipeline),
        )?;
        drop(retained_pipeline);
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
        let _ = (sources, next);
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
            binding_layouts: assembly.layouts.clone(),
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
            let directory = origin.directory;
            if let Some(directory) = directory {
                requirements.bind(&[resources.descriptor_witness(directory)?])?;
            }
            Marker::origin(
                device,
                resources,
                &draw,
                origin.texture,
                origin.camera,
                directory,
                modes,
            )?
        } else {
            None
        };
        // Once installed, the executable cannot regress. An unresolved
        // draw (including any operand patch commands) owns a separate
        // recording so its executable cannot hold earlier ready work.
        let mut split =
            (origin.is_some() || !pipeline.original.installed()).then(|| device.begin_recording());
        let recording = split.as_mut().unwrap_or(recording);
        // Only a real composite observer retains a second consumer. Ordinary
        // draws transfer their single owned invocation to the native source.
        let composite = if origin.is_none() && pipeline.composite {
            let effects = crate::graphics::native_scene::Effects::from_dynamic(
                &raster_values,
                attachments.formats.len(),
                assembly.packet.global_writes,
            );
            Some(Arc::new(Marker::Composite {
                draw: Box::new(draw.clone()),
                shaders: assembly.packet.clone(),
                pipeline: pipeline.original.clone(),
                effects,
            }))
        } else {
            None
        };
        device
            .record(recording, |record| {
                arguments::patch_indirect(
                    record,
                    &draw.args,
                    &assembly.stages,
                    mesh_words.as_ref(),
                )?;
                record.guest_draw_planned(
                    &template.native,
                    &pipeline.original,
                    assembly.packet,
                    draw,
                    samples,
                )
            })
            .map_err(fault)?;
        if let Some(marker) = origin {
            return Ok(Some(SceneDraw::Before {
                marker: Arc::new(marker),
                draw: split.unwrap(),
            }));
        }
        if let Some(draw) = split {
            Ok(Some(SceneDraw::Deferred {
                draw,
                after: composite,
            }))
        } else {
            Ok(composite.map(SceneDraw::After))
        }
    }
}
