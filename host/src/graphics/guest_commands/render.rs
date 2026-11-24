//! Assemble one native graphics launch from retained stage and target products.
mod arguments;
mod assembly;
mod capture;
pub(super) use capture::Captured;
mod fade;
mod geometry;
use geometry::{Geometry, OriginOperands};
mod template;
pub(super) use template::{DrawInvocation, DrawTemplate};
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
use std::{collections::HashMap, sync::Arc};

#[derive(Default)]
pub(super) struct Cache {
    rates: rate::Rates,
    pipelines: pipelines::Cache,
    interfaces: HashMap<InterfaceKey, Arc<InputLayout>>,
    assembly: Option<Arc<Assembly>>,
}

impl Cache {
    pub(super) fn cancel_preparation(&self) {
        self.pipelines.cancel();
    }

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
    attributes: [u32; 16],
    streams: [[u32; 2]; 16],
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
        let sources = [if captured.geometry.mesh { 7 } else { 0 }, 1]
            .map(|slot| register.stages[slot].source.as_ref());
        self.record_ready(
            captured.geometry,
            stages,
            graphics,
            sources,
            Some(OriginOperands {
                texture: register.stages[1].bindings.textures[10],
                camera: register.stages[1].bindings.ubo[0],
                directory: register.patch.texture_pool.as_ref(),
            }),
            None,
            modes,
            resources,
            device,
            recording,
            requirements,
            scene_enabled,
            samples,
        )
    }

    fn record_ready(
        &mut self,
        geometry: Geometry,
        stages: pipelines::StageSet<Arc<StagePacket>>,
        graphics: &dyn GraphicsRead,
        sources: [Option<&Arc<shader::native::Source>>; 2],
        origin: Option<OriginOperands<'_>>,
        template: Option<&DrawTemplate>,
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
            mesh: _,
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
        if self.assembly.as_ref().is_none_or(|a| !a.matches(&stages)) {
            self.assembly = Some(Arc::new(Assembly::new(stages, device.caps())));
        }
        let assembly = self.assembly.as_ref().unwrap().clone();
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
        let mut retained_pipeline = template.map(|t| t.state.lock().unwrap());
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
            retained_pipeline.as_deref_mut().map(|s| &mut s.pipeline),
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
        // recording so its Point::Pipeline cannot hold earlier ready work.
        let mut split = (origin.is_some() || template.is_some() && !pipeline.original.installed())
            .then(|| device.begin_recording());
        let recording = split.as_mut().unwrap_or(recording);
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
                if let Some(template) = template {
                    record.guest_draw_planned(
                        &template.native,
                        &pipeline.original,
                        &assembly.packet,
                        &draw,
                        samples,
                    )
                } else {
                    record.guest_draw(&pipeline.original, &assembly.packet, &draw, samples)
                }
            })
            .map_err(fault)?;
        if let Some(marker) = origin {
            return Ok(Some(SceneDraw::Before {
                marker: Arc::new(marker),
                draw: split.unwrap(),
            }));
        }
        let after = pipeline.composite.map(|effects| {
            Arc::new(Marker::Composite {
                draw: Box::new(draw),
                shaders: assembly.packet.clone(),
                pipeline: pipeline.original.clone(),
                effects,
            })
        });
        if let Some(draw) = split {
            Ok(Some(SceneDraw::Deferred { draw, after }))
        } else {
            Ok(after.map(SceneDraw::After))
        }
    }
}
