//! Assemble one native graphics launch from retained stage and target products.
mod arguments;
mod capture;
pub(super) use capture::Captured;
mod fade;
mod pipelines;
mod rate;
mod stages;
use super::{
    BootFault,
    attachments::Attachments,
    bindings::Registers,
    draw_args::{Command, Draw},
    fault,
    graphics::GraphicsRead,
    raster,
    requirements::Requirements,
    state_objects::COLOR,
    vertices::Vertices,
};
use crate::graphics::{
    guest_memory::ReadResources as Resources,
    guest_shaders::{self, GraphicsInterface, Launch, RootWords, StagePacket, StageRequest},
    native_backend::{DeviceModes, Preparation as Device},
    native_scene::Marker,
};
use nvn::{BindingLayout, DrawArgs, Recording, ShaderPacket, abi as vk};
pub(in crate::graphics::guest_commands) use pipelines::Demand;
pub(super) use stages::planning_requests;
use std::{collections::HashMap, sync::Arc};

#[derive(Default)]
pub(super) struct Cache {
    rates: rate::Rates,
    pipelines: pipelines::Cache,
    interfaces: HashMap<InterfaceKey, Arc<InputLayout>>,
    assembly: Option<Assembly>,
}

impl Cache {
    pub(super) fn demand(&self) -> Demand {
        self.pipelines.demand()
    }
}

#[derive(Clone, Eq, PartialEq, Hash)]
struct InterfaceKey {
    attributes: [u32; 16],
    streams: [[u32; 2]; 16],
    formats: Box<[vk::Format]>,
}

struct InputLayout {
    vertices: Vertices,
    interface: Arc<GraphicsInterface>,
    fetch: Arc<pipelines::Fetch>,
    vertex_input: Option<Arc<nvn::VertexInput>>,
    colors: Arc<[vk::Format]>,
}

struct Assembly {
    selector: nvn::graphics::rate_palette::Selector,
    stages: pipelines::StageSet<Arc<StagePacket>>,
    packet: ShaderPacket,
    layouts: Arc<[BindingLayout]>,
    schema: Arc<[BindingLayout]>,
}

pub(super) enum SceneDraw {
    Before {
        marker: Arc<Marker>,
        draw: Recording,
    },
    After(Arc<Marker>),
}

impl Assembly {
    fn new(stages: pipelines::StageSet<Arc<StagePacket>>, caps: &nvn::GpuCaps) -> Self {
        let mut layouts = Vec::new();
        let mut uses = Vec::new();
        let materials = stages
            .iter()
            .flatten()
            .map(|s| &s.materials)
            .filter(|m| !m.is_empty());
        let mut stages_with_material = materials.clone();
        let materials = match (stages_with_material.next(), stages_with_material.next()) {
            (None, _) => Arc::default(),
            (Some(only), None) => Arc::clone(only),
            _ => materials.flat_map(|s| s.iter().cloned()).collect(),
        };
        let mut null_checks = Vec::new();
        let mut qualifiers = Vec::new();
        let mut roots = [0; 8];
        for stage in stages.iter().flatten() {
            roots[stage.artifact.stage.native_index()] = stage.root;
            layouts.extend_from_slice(&stage.layout);
            uses.extend_from_slice(&stage.uses);
            null_checks.extend_from_slice(&stage.null_checks);
            qualifiers.extend_from_slice(&stage.qualifiers);
        }
        let schema = BindingLayout::graphics_schema(&layouts, caps);
        Self {
            selector: rate::selector(&stages),
            stages,
            packet: ShaderPacket {
                null_checks: null_checks.into(),
                roots,
                uses: uses.into(),
                materials,
                qualifiers: qualifiers.into(),
            },
            layouts: layouts.into(),
            schema,
        }
    }

    fn matches(&self, stages: &pipelines::StageSet<Arc<StagePacket>>) -> bool {
        self.stages.iter().zip(stages).all(|(a, b)| match (a, b) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        })
    }
}

impl Cache {
    pub fn record(
        &mut self,
        next: Draw,
        graphics: &dyn GraphicsRead,
        register: &Registers,
        modes: DeviceModes,
        shaders: &mut guest_shaders::State,
        resources: &Resources,
        device: &mut Device,
        recording: &mut Recording,
        requirements: &mut Requirements,
        scene_enabled: bool,
        samples: Option<&nvn::Samples>,
        records: &nvn::RecordingPool,
    ) -> Result<Option<SceneDraw>, BootFault> {
        let Some(mut captured) = self.capture(
            next, graphics, register, shaders, resources, device, records, None,
        )?
        else {
            return Ok(None);
        };
        let mut stages: pipelines::StageSet<Arc<StagePacket>> = Default::default();
        for (output, captured) in stages.iter_mut().zip(&mut captured.stages) {
            if let Some(captured) = captured.take() {
                *output = Some(shaders.materialize_packet(device, resources, captured, records)?);
            }
        }
        self.record_captured(
            captured,
            stages,
            graphics,
            register,
            modes,
            resources,
            device,
            recording,
            requirements,
            scene_enabled,
            samples,
        )
    }

    pub(in crate::graphics::guest_commands) fn record_captured(
        &mut self,
        captured: Captured,
        stages: pipelines::StageSet<Arc<StagePacket>>,
        graphics: &dyn GraphicsRead,
        register: &Registers,
        modes: DeviceModes,
        resources: &Resources,
        device: &mut Device,
        recording: &mut Recording,
        requirements: &mut Requirements,
        scene_enabled: bool,
        samples: Option<&nvn::Samples>,
    ) -> Result<Option<SceneDraw>, BootFault> {
        let Captured {
            next,
            mesh,
            topology,
            attachments,
            area,
            extent,
            inputs,
            args,
            index,
            mesh_words,
            ..
        } = captured;
        for packet in stages.iter().flatten() {
            requirements.bind(packet.descriptor_witnesses())?;
            requirements.holes(&packet.holes);
            requirements.pointers(&packet.pointers);
        }
        if self
            .assembly
            .as_ref()
            .is_none_or(|assembly| !assembly.matches(&stages))
        {
            self.assembly = Some(Assembly::new(stages, device.caps()));
        }
        let assembly = self.assembly.as_ref().unwrap();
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
            assembly,
            attachments.samples,
            extent,
            !modes.upper_left,
        )?;
        let pipeline = self.pipelines.live(
            device,
            graphics,
            modes,
            topology,
            restart,
            &inputs,
            &attachments,
            assembly,
            scene_enabled,
            primitive,
        )?;
        let (viewport, scissor) = raster::viewport_and_scissor(graphics, extent, modes.upper_left)?;
        let vertices = inputs.vertices.resolve(graphics, device)?;
        let diagnostics = (device.scene_window_trace_enabled()
            && attachments
                .colors
                .iter()
                .flatten()
                .any(|view| device.scene_window_trace_candidate(view.surface())))
        .then(|| {
            let sources = [if mesh { 7 } else { 0 }, 1].map(|slot| {
                register.stages[slot]
                    .source
                    .as_ref()
                    .map_or([0; 32], |s| s.identity())
            });
            Arc::new(nvn::scene::DrawDiagnostics {
                sources,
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
            let directory = register.patch.texture_pool.as_ref();
            if let Some(directory) = directory {
                requirements.bind(&[resources.descriptor_witness(directory)?])?;
            }
            Marker::origin(
                device,
                resources,
                &draw,
                &register.stages[1].bindings,
                directory,
                modes,
            )?
        } else {
            None
        };
        let mut split = origin.map(|marker| (Arc::new(marker), device.begin_recording()));
        let recording = split.as_mut().map_or(recording, |(_, draw)| draw);
        device
            .record(recording, |record| {
                arguments::patch_indirect(
                    record,
                    &draw.args,
                    &assembly.stages,
                    mesh_words.as_ref(),
                )?;
                record.guest_draw(&pipeline.original, &assembly.packet, &draw, samples)
            })
            .map_err(fault)?;
        if let Some((marker, draw)) = split {
            return Ok(Some(SceneDraw::Before { marker, draw }));
        }
        Ok(pipeline.composite.map(|effects| {
            SceneDraw::After(Arc::new(Marker::Composite {
                draw: Box::new(draw),
                shaders: assembly.packet.clone(),
                pipeline: pipeline.original.clone(),
                effects,
            }))
        }))
    }
}
