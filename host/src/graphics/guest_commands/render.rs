//! Assemble one native graphics launch from retained stage and target products.
use super::{
    BootFault,
    attachments::Attachments,
    bindings::Registers,
    draw_args::{Command, Draw},
    fault,
    graphics::Graphics,
    raster,
    requirements::Requirements,
    state_objects::COLOR,
    vertices::Vertices,
};
use crate::graphics::{
    guest_memory::Resources,
    guest_shaders::{self, GraphicsInterface, Launch, RootWords, StagePacket, StageRequest},
    native_backend::DeviceModes,
    native_scene::{Effects, Marker},
};
use nvn::{BindingLayout, Device, DrawArgs, Pipeline, Recording, ShaderPacket, abi as vk};
use std::{collections::HashMap, sync::Arc};

#[derive(Default)]
pub(super) struct Cache {
    pipelines: HashMap<PipelineKey, Installed>,
    interfaces: HashMap<InterfaceKey, Arc<InputLayout>>,
    assembly: Option<Assembly>,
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
}

#[derive(Eq, PartialEq, Hash)]
struct PipelineKey {
    shader: [Option<[u8; 32]>; 2],
    bindings: Arc<[BindingLayout]>,
    inputs: InterfaceKey,
    topology: vk::PrimitiveTopology,
    restart: bool,
    samples: vk::SampleCountFlags,
    depth: vk::Format,
    stencil: vk::Format,
    fixed: Vec<u64>,
}

struct Assembly {
    stages: [Option<Arc<StagePacket>>; 2],
    packet: ShaderPacket,
    layouts: Arc<[BindingLayout]>,
}

struct Installed {
    original: Pipeline,
    composite: Option<Effects>,
}

pub(super) enum SceneDraw {
    Before {
        marker: Arc<Marker>,
        draw: Recording,
    },
    After(Arc<Marker>),
}

impl Assembly {
    fn new(stages: [Option<Arc<StagePacket>>; 2]) -> Self {
        let mut layouts = Vec::new();
        let mut uses = Vec::new();
        let mut descriptors = Vec::new();
        let mut roots = [0; 8];
        for stage in stages.iter().flatten() {
            roots[stage.artifact.stage.native_index()] = stage.root;
            layouts.extend_from_slice(&stage.layout);
            uses.extend_from_slice(&stage.uses);
            descriptors.extend_from_slice(&stage.descriptors);
        }
        Self {
            stages,
            packet: ShaderPacket {
                roots,
                uses: uses.into(),
                descriptors: descriptors.into(),
            },
            layouts: layouts.into(),
        }
    }

    fn matches(&self, stages: &[Option<Arc<StagePacket>>; 2]) -> bool {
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
        graphics: &Graphics,
        register: &Registers,
        modes: DeviceModes,
        shaders: &mut guest_shaders::State,
        resources: &Resources,
        device: &mut Device,
        recording: &mut Recording,
        requirements: &mut Requirements,
        scene_enabled: bool,
    ) -> Result<Option<SceneDraw>, BootFault> {
        if next.empty() || graphics.render_enable == Some(false) {
            return Ok(None);
        }
        let topology = next
            .topology
            .ok_or_else(|| fault("native NVN mesh dispatch is not qualified"))?;
        if register.stages[2..5]
            .iter()
            .any(|stage| stage.source.is_some())
        {
            return Err(fault(
                "geometry/tessellation stage interface is not qualified for native NVN",
            ));
        }
        let targets = graphics
            .targets
            .as_ref()
            .ok_or_else(|| fault("NVN draw has no attachments in its resolved queue state"))?;
        let attachments = Attachments::get(device, targets)?;
        let input_key = InterfaceKey {
            attributes: graphics.attributes.unwrap_or_default(),
            streams: graphics
                .streams
                .unwrap_or_default()
                .map(|stream| [stream.stride, stream.divisor]),
            formats: attachments.formats.clone(),
        };
        let inputs = if let Some(inputs) = self.interfaces.get(&input_key) {
            inputs.clone()
        } else {
            let mut interface = GraphicsInterface::default();
            interface.color_formats(attachments.formats.iter().copied());
            let vertices = Vertices::new(graphics, &mut interface)?;
            let inputs = Arc::new(InputLayout {
                vertices,
                interface: Arc::new(interface),
            });
            self.interfaces.insert(input_key.clone(), inputs.clone());
            inputs
        };
        let mut driver = [0; 6];
        driver[0] = match next.command {
            Command::Direct { first_instance, .. } | Command::Indexed { first_instance, .. } => {
                first_instance
            }
            _ => 0,
        };
        let (args, index) = physical_args(device, next.command)?;
        let launch = if matches!(args, DrawArgs::Indirect { .. }) {
            Launch::GraphicsIndirect(driver)
        } else {
            Launch::Graphics(driver)
        };
        let mut stages = [None, None];
        for (i, output) in stages.iter_mut().enumerate() {
            let stage = &register.stages[i];
            let Some(source) = &stage.source else {
                if i == 0 {
                    return Err(fault(
                        "NVN draw has no vertex shader in its resolved queue state",
                    ));
                }
                continue;
            };
            let packet = shaders.prepare_packet(
                device,
                resources,
                StageRequest {
                    source,
                    bindings: &stage.bindings,
                    launch,
                    graphics: Some(&inputs.interface),
                    textures: register.patch.texture_pool.as_ref(),
                    samplers: register.patch.sampler_pool.as_ref(),
                    words: RootWords {
                        flags: (graphics.color.unwrap_or(COLOR) >> 12) & 15,
                        alpha_reference: graphics.alpha_ref.unwrap_or_default().to_bits(),
                        first_mesh_group: 0,
                    },
                },
            )?;
            requirements.bind(packet.descriptor_witnesses())?;
            *output = Some(packet);
        }
        if self
            .assembly
            .as_ref()
            .is_none_or(|assembly| !assembly.matches(&stages))
        {
            self.assembly = Some(Assembly::new(stages));
        }
        let assembly = self.assembly.as_ref().unwrap();
        let restart = if let Some(index_value) = graphics.restart.flatten() {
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
        let key = PipelineKey {
            shader: std::array::from_fn(|i| {
                assembly.stages[i]
                    .as_ref()
                    .map(|stage| stage.artifact.fingerprint)
            }),
            bindings: assembly.layouts.clone(),
            inputs: input_key,
            topology,
            restart,
            samples: attachments.samples,
            depth: attachments.depth_format,
            stencil: attachments.stencil_format,
            fixed: fixed_key(graphics, modes),
        };
        let pipeline = match self.pipelines.entry(key) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let words = assembly.stages[1]
                    .as_ref()
                    .map_or(0, |stage| stage.artifact.program.fragment_mask);
                let outputs: [u32; 8] = std::array::from_fn(|i| words >> (4 * i) & 15);
                let (colors, logic_op) = raster::output(graphics, &attachments.formats, &outputs)?;
                let recipe = nvn::graphics::GraphicsRecipe {
                    vertex_bindings: &inputs.vertices.bindings,
                    vertex_attributes: &inputs.vertices.attributes,
                    topology,
                    primitive_restart: restart,
                    raster: raster::raster(
                        graphics,
                        topology,
                        assembly.stages[1].as_ref().is_some_and(|stage| {
                            stage
                                .artifact
                                .interface
                                .inputs
                                .iter()
                                .any(|input| input.flat)
                        }),
                    )?,
                    depth: raster::depth(
                        graphics,
                        attachments.depth_format,
                        attachments.stencil_format,
                    )?,
                    colors: &colors,
                    depth_format: attachments.depth_format,
                    stencil_format: attachments.stencil_format,
                    logic_op,
                    blend_constants: graphics.blend_color.unwrap_or_default(),
                    sample_mask: graphics.sample_mask.unwrap_or(u32::MAX),
                    alpha_to_coverage: graphics.alpha_to_coverage.unwrap_or_default(),
                    negative_one_to_one: modes.negative_one_to_one,
                };
                let shaders = assembly
                    .stages
                    .iter()
                    .flatten()
                    .map(|stage| stage.stage())
                    .collect::<Vec<_>>();
                let composite = if scene_enabled
                    && assembly.stages[1]
                        .as_ref()
                        .and_then(|stage| stage.scene_stage())
                        == Some(shader::native::ScenePostprocessStage::Composite)
                {
                    let writes = assembly.stages.iter().flatten().any(|stage| {
                        stage.artifact.interface.global_access & shader::native::ACCESS_WRITE != 0
                    });
                    Some(Effects::from_pipeline(&recipe, writes))
                } else {
                    None
                };
                entry.insert(Installed {
                    original: device
                        .graphics(
                            &recipe,
                            &shaders,
                            &assembly.layouts,
                            attachments.samples,
                            false,
                            0,
                        )
                        .map_err(fault)?,
                    composite,
                })
            }
        };
        let (viewport, scissor) =
            raster::viewport_and_scissor(graphics, attachments.extent, modes.upper_left)?;
        let vertices = inputs.vertices.resolve(graphics, device)?;
        let area = attachments.area();
        let draw = nvn::Draw {
            colors: attachments.colors.clone(),
            depth: attachments.depth.clone(),
            stencil: attachments.stencil.clone(),
            area,
            viewport,
            scissor,
            index,
            vertices,
            args,
        };
        let origin = if scene_enabled
            && assembly.stages[1]
                .as_ref()
                .is_some_and(|stage| stage.scene_origin_reader())
        {
            let directory = register.patch.texture_pool.as_ref();
            if let Some(directory) = directory {
                requirements.bind(&[resources.descriptor_witness(directory)])?;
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
                if let DrawArgs::Indirect {
                    ref source,
                    indexed,
                    ..
                } = draw.args
                {
                    let base = source.slice(if indexed { 16 } else { 12 }, 4)?;
                    for stage in assembly.stages.iter().flatten() {
                        if let Some(input) = &stage.indirect_driver {
                            record.copy_physical(&base, input, 4)?;
                        }
                    }
                }
                record.draw(&pipeline.original, &assembly.packet, &draw)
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

fn physical_args(
    device: &Device,
    command: Command,
) -> Result<(DrawArgs, Option<(nvn::PhysicalSlice, vk::IndexType)>), BootFault> {
    Ok(match command {
        Command::Direct {
            count,
            instances,
            first,
            first_instance,
        } => (
            DrawArgs::Direct {
                count,
                instances,
                first,
                first_instance,
            },
            None,
        ),
        Command::Indexed {
            index,
            count,
            instances,
            first_instance,
            vertex_offset,
        } => {
            let indices = device
                .binding(index.address, index.bytes * u64::from(count))
                .map_err(fault)?;
            (
                DrawArgs::Indexed {
                    count,
                    instances,
                    first: 0,
                    vertex_offset,
                    first_instance,
                },
                Some((indices, index.format)),
            )
        }
        Command::Indirect { arguments, index } => {
            let size = if index.is_some() { 20 } else { 16 };
            let source = device.binding(arguments, size).map_err(fault)?;
            let index = index
                .map(|index| {
                    device
                        .binding_tail(index.address)
                        .map(|span| (span, index.format))
                })
                .transpose()
                .map_err(fault)?;
            (
                DrawArgs::Indirect {
                    source,
                    indexed: index.is_some(),
                    count: 1,
                    stride: size as u32,
                },
                index,
            )
        }
        _ => {
            return Err(fault(
                "native NVN mesh argument conversion is not qualified",
            ));
        }
    })
}

fn fixed_key(g: &Graphics, modes: DeviceModes) -> Vec<u64> {
    let mut key = Vec::with_capacity(32);
    key.extend(g.blend.map(|v| v.unwrap_or(super::state_objects::BLEND)));
    key.extend([
        u64::from(g.color.unwrap_or(COLOR)),
        u64::from(g.channel_mask.unwrap_or(u32::MAX)),
        u64::from(g.polygon.unwrap_or(super::state_objects::POLYGON)),
        g.depth.unwrap_or(super::state_objects::DEPTH),
        u64::from(g.sample_mask.unwrap_or(u32::MAX)),
        u64::from(g.line_width.unwrap_or(1.).to_bits()),
        u64::from(g.alpha_to_coverage.unwrap_or_default())
            | u64::from(g.depth_clamp.unwrap_or_default()) << 1
            | u64::from(g.raster_discard.unwrap_or_default()) << 2
            | u64::from(modes.negative_one_to_one) << 3,
    ]);
    key.extend(
        g.blend_color
            .unwrap_or_default()
            .map(|v| u64::from(v.to_bits())),
    );
    key.extend(
        g.depth_bias
            .unwrap_or_default()
            .map(|v| u64::from(v.to_bits())),
    );
    for [read, write, reference] in g.stencil {
        key.extend(
            [
                read.unwrap_or(u32::MAX),
                write.unwrap_or(u32::MAX),
                reference.unwrap_or(0),
            ]
            .map(u64::from),
        );
    }
    key
}
