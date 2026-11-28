//! Assemble one native graphics launch from retained stage and target products.
mod arguments;
mod assembly;
mod fade;
mod geometry;
use geometry::{Geometry, OriginOperands};
mod template;
pub(super) use template::{DrawInvocation, DrawSources, DrawTemplate};
mod pipelines;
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
use std::{
    collections::HashMap,
    sync::{Arc, OnceLock},
};

#[derive(Default)]
pub(super) struct Cache {
    rates: rate::Rates,
    pipelines: pipelines::Cache,
    vertex_layouts: HashMap<VertexKey, Arc<VertexLayout>>,
    fragment_interfaces: HashMap<Arc<[vk::Format]>, Arc<GraphicsInterface>>,
}

impl Cache {
    pub(super) fn cancel_preparation(&self) {
        self.pipelines.cancel();
    }

    pub(super) fn demand(&self) -> Demand {
        self.pipelines.demand()
    }

    fn fragment_interface<'a>(&mut self, targets: &'a Attachments) -> &'a Arc<GraphicsInterface> {
        // One nomination per original targets owner, not per draw or per
        // vertex/fragment pairing. Distinct target objects share equivalent IO.
        targets.fragment_interface(|| {
            self.fragment_interfaces
                .entry(targets.formats.clone())
                .or_insert_with(|| {
                    let mut interface = GraphicsInterface::default();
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
    fn record_ready(
        &mut self,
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
            requirements.pointers(&packet.pointers);
        }
        let assembly = Assembly::new(stages, device.caps());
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
        let (primitive, rate) = self.rates.prepare(
            device,
            graphics,
            &assembly,
            attachments.samples,
            extent,
            !modes.upper_left,
        )?;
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
            primitive,
            Some(&mut retained_pipeline.pipeline),
        )?;
        drop(retained_pipeline);
        let (viewport, scissor) = raster::viewport_and_scissor(graphics, extent, modes.upper_left)?;
        let vertices = inputs.vertices.resolve(graphics, device)?;
        let diagnostics = (super::super::native_scene::world_input_enabled()
            || device.scene_window_trace_enabled()
                && attachments
                    .colors
                    .iter()
                    .flatten()
                    .any(|view| device.scene_window_trace_candidate(view.surface())))
        .then(|| {
            let sources = sources.map(|source| source.map_or([0; 32], |s| s.identity()));
            Arc::new(nvn::scene::DrawDiagnostics {
                sources,
                world_c3: std::array::from_fn(|i| {
                    assembly.stages[i].as_ref().map_or((0, 0), |s| s.world_c3)
                }),
                fragment_c7: assembly.stages[1]
                    .as_ref()
                    .and_then(|s| s.fade_operand.as_deref().cloned()),
                vertex_palette: assembly.stages[0]
                    .as_ref()
                    .and_then(|s| s.fade_operand.as_deref().cloned()),
                vertex_fetch: (sources == [nvn::scene::FADE_VERTEX, nvn::scene::FADE_FRAGMENT])
                    .then(|| {
                        fade::fetch(
                            &inputs.vertices,
                            graphics,
                            &vertices,
                            next.command,
                            index.as_ref(),
                        )
                    }),
            })
        });
        let draw = nvn::Draw {
            rate,
            colors: attachments.colors.clone(),
            depth: attachments.depth.clone(),
            stencil: attachments.stencil.clone(),
            area,
            viewport,
            scissor,
            raster_values: Some(raster::values(graphics)),
            index,
            vertices,
            binding_layouts: assembly.layouts.clone(),
            vertex_input: inputs.vertex_input.clone(),
            args,
            diagnostics,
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
        let origin = if origin.is_none()
            && scene_enabled
            && modes.negative_one_to_one
            && super::super::native_scene::world_input_enabled()
        {
            super::super::native_scene::depth_probe::Candidate::qualify(&draw, &assembly.stages)
                .map(|candidate| {
                    requirements.mappings(candidate.bank.mapping_witnesses());
                    Marker::WorldDepth(candidate)
                })
        } else {
            origin
        };
        // Once installed, the executable cannot regress. An unresolved
        // draw (including any operand patch commands) owns a separate
        // recording so its executable cannot hold earlier ready work.
        let mut split =
            (origin.is_some() || !pipeline.original.installed()).then(|| device.begin_recording());
        let recording = split.as_mut().unwrap_or(recording);
        // Only a real composite observer retains a second consumer. Ordinary
        // draws transfer their single owned invocation to the native source.
        let composite = if origin.is_none() {
            pipeline.composite.map(|effects| {
                Arc::new(Marker::Composite {
                    draw: Box::new(draw.clone()),
                    shaders: assembly.packet.clone(),
                    pipeline: pipeline.original.clone(),
                    effects,
                })
            })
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
                super::argument_probe::mesh(
                    record,
                    &draw,
                    mesh_words.as_ref(),
                    sources
                        .iter()
                        .zip([assembly.stages[3].as_ref(), assembly.stages[1].as_ref()])
                        .filter_map(|(source, stage)| {
                            Some((source.as_ref()?.identity(), stage?.artifact.fingerprint))
                        }),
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
