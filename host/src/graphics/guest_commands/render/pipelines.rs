//! Startup and live drawing install the same device-local graphics executable.
mod live;
mod retained;
pub(super) use retained::Retained;
mod startup;
pub(in crate::graphics::guest_commands) use live::Demand;

use super::{
    Assembly, Attachments, BootFault, DeviceModes, GraphicsRead, InputLayout, fault, guest_shaders,
    raster,
};
use crate::graphics::native_scene::Effects;
use nvn::{BindingLayout, Device, Pipeline, PipelineCompiler, abi as vk, graphics::GraphicsRecipe};
use shader::native as n;
use std::{collections::HashMap, path::PathBuf, sync::Arc};

/// Retained executable slots: vertex, fragment, task, mesh. Unlike guest
/// registers these contain only stages actually consumed by the launch.
pub(super) type StageSet<T> = [Option<T>; 4];

#[derive(Default)]
pub(super) struct Cache {
    installed: HashMap<Key, Installed>,
    root: Option<PathBuf>,
    startup_hits: usize,
    live: live::Compiler,
}

impl Cache {
    pub(super) fn demand(&self) -> Demand {
        self.live.demand()
    }
}

#[derive(Clone, Eq, Hash, PartialEq)]
struct Key {
    stages: StageSet<[u8; 32]>,
    descriptors: Arc<[BindingLayout]>,
    fetch: Option<Arc<Fetch>>,
    colors: Arc<[vk::Format]>,
    fixed: Fixed,
}

/// Canonical Vulkan fetch declarations, not opaque guest registers. Equivalent
/// orderings in a retained recipe and a live stream name the same executable.
#[derive(Eq, Hash, PartialEq)]
pub(super) struct Fetch {
    bindings: Box<[[u32; 3]]>,
    attributes: Box<[[u32; 4]]>,
}

impl Fetch {
    pub fn new(
        bindings: &[vk::VertexInputBindingDescription],
        attributes: &[vk::VertexInputAttributeDescription],
    ) -> Self {
        let mut bindings: Box<[_]> = bindings
            .iter()
            .map(|b| [b.binding, b.stride, b.input_rate.as_raw() as u32])
            .collect();
        let mut attributes: Box<[_]> = attributes
            .iter()
            .map(|a| [a.location, a.binding, a.format.as_raw() as u32, a.offset])
            .collect();
        bindings.sort_unstable();
        attributes.sort_unstable();
        Self {
            bindings,
            attributes,
        }
    }
}

#[derive(Clone, Eq, Hash, PartialEq)]
struct Fixed {
    rate: super::rate::Primitive,
    topology: vk::PrimitiveTopology,
    restart: bool,
    samples: vk::SampleCountFlags,
    depth: vk::Format,
    stencil: vk::Format,
    negative: bool,
    blend: [u64; 8],
    color: u32,
    channel_mask: u32,
    polygon: u32,
    depth_stencil: u64,
    depth_bounds: Option<[u32; 2]>,
    mask: u32,
    line: u32,
    coverage: bool,
    clamp: bool,
    discard: bool,
    blend_color: [u32; 4],
    bias: [u32; 3],
    stencil_values: [[u32; 3]; 2],
}

impl Fixed {
    fn key(
        g: &dyn GraphicsRead,
        topology: vk::PrimitiveTopology,
        restart: bool,
        samples: vk::SampleCountFlags,
        depth: vk::Format,
        stencil: vk::Format,
        negative: bool,
    ) -> Self {
        use super::super::state_objects::{BLEND, COLOR, DEPTH, POLYGON};
        Self {
            topology,
            rate: Default::default(),
            restart,
            samples,
            depth,
            stencil,
            negative,
            blend: std::array::from_fn(|i| g.blend(i).unwrap_or(BLEND) & !7),
            color: g.color().unwrap_or(COLOR) & 0xfff,
            channel_mask: g.channel_mask().unwrap_or(u32::MAX),
            // Only these bits reach raster::raster and raster::depth. The
            // guest objects also carry data outside their packed state fields.
            polygon: g.polygon().unwrap_or(POLYGON) & 0xff,
            depth_stencil: g.depth().unwrap_or(DEPTH) & ((1 << 39) - 1),
            depth_bounds: g
                .depth_bounds()
                .flatten()
                .filter(|_| depth != vk::Format::UNDEFINED),
            mask: g.sample_mask().unwrap_or(u32::MAX),
            line: g.line_width().unwrap_or(1.).to_bits(),
            coverage: g.alpha_to_coverage().unwrap_or_default(),
            clamp: g.depth_clamp().unwrap_or_default(),
            discard: g.raster_discard().unwrap_or_default(),
            blend_color: g.blend_color().unwrap_or_default().map(f32::to_bits),
            bias: g.depth_bias().unwrap_or_default().map(f32::to_bits),
            stencil_values: std::array::from_fn(|face| {
                let [read, write, reference] = g.stencil(face);
                [
                    read.unwrap_or(u32::MAX),
                    write.unwrap_or(u32::MAX),
                    reference.unwrap_or(0),
                ]
            }),
        }
    }
}

#[derive(Clone)]
struct Installed {
    pipeline: Pipeline,
    effects: Effects,
    prepared: bool,
}

pub(super) struct DrawPipeline {
    pub original: Pipeline,
    pub composite: Option<Effects>,
}

#[derive(Clone, Copy)]
struct Executable<'a> {
    artifacts: StageSet<&'a Arc<n::Artifact>>,
    bindings: &'a [vk::VertexInputBindingDescription],
    attributes: &'a [vk::VertexInputAttributeDescription],
    graphics: &'a dyn GraphicsRead,
}

impl Key {
    fn capture_shader_identities(&self, pipeline: &Pipeline) {
        static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !*ENABLED.get_or_init(|| {
            std::env::var("ZELDA_GPU_OPERATION_PROFILE_CAUSAL").as_deref() == Ok("1")
        }) {
            return;
        }
        let stages = [
            vk::ShaderStageFlags::VERTEX,
            vk::ShaderStageFlags::FRAGMENT,
            vk::ShaderStageFlags::TASK_EXT,
            vk::ShaderStageFlags::MESH_EXT,
        ];
        pipeline.retain_shader_identities(
            stages
                .into_iter()
                .zip(self.stages)
                .filter_map(|(stage, fingerprint)| fingerprint.map(|id| (stage, id))),
        );
    }

    fn trace_id(&self) -> u64 {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hash = DefaultHasher::new();
        self.hash(&mut hash);
        hash.finish()
    }

    fn new(
        artifacts: StageSet<&n::Artifact>,
        descriptors: Arc<[BindingLayout]>,
        fetch: Option<Arc<Fetch>>,
        colors: Arc<[vk::Format]>,
        mut fixed: Fixed,
    ) -> Self {
        for (slot, blend) in fixed.blend.iter_mut().enumerate() {
            if slot >= colors.len() {
                *blend = 0;
                fixed.color &= !(1 << slot);
                fixed.channel_mask &= !(15 << (4 * slot));
            } else {
                *blend = raster::blend_equation(fixed.color & (1 << slot) != 0, *blend);
            }
        }
        Self {
            stages: artifacts.map(|stage| stage.map(|a| a.fingerprint)),
            descriptors,
            fetch,
            colors,
            fixed,
        }
    }

    fn install(
        &self,
        device: &PipelineCompiler,
        e: Executable<'_>,
        prepared: bool,
    ) -> Result<Installed, InstallError> {
        let p = &self.fixed;
        let (pipeline, effects) = self.prepare(device.caps(), e, |recipe, shaders| {
            device
                .guest_graphics(recipe, shaders, &self.descriptors, p.samples, p.rate.op)
                .map_err(InstallError::Device)
        })?;
        self.capture_shader_identities(&pipeline);
        Ok(Installed {
            pipeline,
            effects,
            prepared,
        })
    }

    fn prepare<R>(
        &self,
        caps: &nvn::GpuCaps,
        e: Executable<'_>,
        start: impl FnOnce(
            &GraphicsRecipe<'_>,
            &[nvn::graphics::DeviceShaderStage<'_>],
        ) -> Result<R, InstallError>,
    ) -> Result<(R, Effects), InstallError> {
        let g = e.graphics;
        let p = &self.fixed;
        let words = e.artifacts[1].map_or(0, |s| s.program.fragment_mask);
        let outputs: [u32; 8] = std::array::from_fn(|i| words >> (4 * i) & 15);
        let (colors, logic_op) =
            raster::output(g, &self.colors, &outputs).map_err(InstallError::State)?;
        // Vulkan ignores input assembly for mesh shaders, but NVN selects
        // depth bias by the *output* primitive even on that route.
        let raster_topology = match e.artifacts[3] {
            Some(mesh) => mesh_topology(&mesh.spirv).map_err(InstallError::State)?,
            None => p.topology,
        };
        let recipe = GraphicsRecipe {
            vertex_bindings: e.bindings,
            vertex_attributes: e.attributes,
            topology: p.topology,
            primitive_restart: p.restart,
            raster: raster::raster(
                g,
                raster_topology,
                e.artifacts[3].is_none()
                    && e.artifacts[1].is_some_and(|s| s.interface.inputs.iter().any(|i| i.flat)),
            )
            .map_err(InstallError::State)?,
            depth: raster::depth(g, p.depth, p.stencil).map_err(InstallError::State)?,
            depth_bounds: p.depth_bounds.map(|b| b.map(f32::from_bits)),
            colors: &colors,
            depth_format: p.depth,
            stencil_format: p.stencil,
            logic_op,
            blend_constants: p.blend_color.map(f32::from_bits),
            sample_mask: p.mask,
            alpha_to_coverage: p.coverage,
            negative_one_to_one: p.negative,
        };
        let constants: Vec<_> = p
            .rate
            .rates
            .iter()
            .enumerate()
            .map(|(i, &v)| (0x56520000 + i as u32, v))
            .collect();
        let shaders = e
            .artifacts
            .into_iter()
            .flatten()
            .map(|s| {
                let mut stage = guest_shaders::device_stage(s, caps);
                if s.interface.writes_shading_rate {
                    if !caps.fragment_rates.as_ref().is_some_and(|c| c.primitive)
                        || s.stage == n::Stage::Mesh && !caps.mesh_rate
                    {
                        return Err(InstallError::State(fault(
                            "native primitive shading rate is not enabled for stage",
                        )));
                    }
                    stage.specialization = &constants;
                }
                Ok(stage)
            })
            .collect::<Result<Vec<_>, _>>()?;
        let writes = e
            .artifacts
            .iter()
            .flatten()
            .any(|s| s.interface.global_access & n::ACCESS_WRITE != 0);
        let effects = Effects::from_pipeline(&recipe, writes);
        Ok((start(&recipe, &shaders)?, effects))
    }
}

#[derive(Debug)]
enum InstallError {
    State(BootFault),
    Device(nvn::Error),
    Startup(BootFault),
}

fn mesh_topology(spirv: &[u32]) -> Result<vk::PrimitiveTopology, BootFault> {
    let mut words = spirv.get(5..).unwrap_or_default();
    while let Some(&header) = words.first() {
        let len = (header >> 16) as usize;
        if len == 0 || len > words.len() {
            break;
        }
        if header as u16 == 16 && len >= 3 {
            match words[2] {
                27 => return Ok(vk::PrimitiveTopology::POINT_LIST),
                5269 => return Ok(vk::PrimitiveTopology::LINE_LIST),
                5298 => return Ok(vk::PrimitiveTopology::TRIANGLE_LIST),
                _ => (),
            }
        }
        words = &words[len..];
    }
    Err(fault("mesh shader has no output primitive execution mode"))
}

impl InstallError {
    fn boot(self) -> BootFault {
        match self {
            Self::State(error) | Self::Startup(error) => error,
            Self::Device(error) => fault(error),
        }
    }
}

impl Cache {
    #[allow(clippy::too_many_arguments)]
    pub fn live(
        &mut self,
        device: &crate::graphics::native_backend::Preparation,
        graphics: &dyn GraphicsRead,
        modes: DeviceModes,
        topology: vk::PrimitiveTopology,
        restart: bool,
        inputs: &InputLayout,
        attachments: &Attachments,
        assembly: &Assembly,
        scene_enabled: bool,
        rate: super::rate::Primitive,
        retained: Option<&mut Retained>,
    ) -> Result<DrawPipeline, BootFault> {
        let artifacts = assembly
            .stages
            .each_ref()
            .map(|s| s.as_ref().map(|s| &s.artifact));
        let key = Key::new(
            artifacts.map(|stage| stage.map(Arc::as_ref)),
            assembly.schema.clone(),
            (!device.caps().dynamic_vertex_input && artifacts[0].is_some())
                .then(|| inputs.fetch.clone()),
            inputs.colors.clone(),
            Fixed {
                rate,
                ..Fixed::key(
                    graphics,
                    topology,
                    restart,
                    attachments.samples,
                    attachments.depth_format,
                    attachments.stencil_format,
                    modes.negative_one_to_one,
                )
            },
        );
        let composite = scene_enabled
            && assembly.stages[1].as_ref().and_then(|s| s.scene_stage())
                == Some(n::ScenePostprocessStage::Composite);
        if let Some(installed) = retained.as_deref().and_then(|slot| slot.get(&key)) {
            return Ok(DrawPipeline {
                original: installed.pipeline.clone(),
                composite: composite.then_some(installed.effects),
            });
        }
        let retain_key = retained.is_some().then(|| key.clone());
        let installed = match self.installed.entry(key) {
            std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
            std::collections::hash_map::Entry::Vacant(e) => {
                let key = e.key();
                let root = self.root.as_deref();
                let installed = self.live.start(
                    key,
                    &device.pipeline_compiler(),
                    Executable {
                        artifacts,
                        bindings: &inputs.vertices.bindings,
                        attributes: &inputs.vertices.attributes,
                        graphics,
                    },
                    || {
                        if let Some(root) = root
                            && let Some(links) = assembly
                                .stages
                                .iter()
                                .flatten()
                                .map(|s| s.graphics_request())
                                .collect::<Option<Vec<_>>>()
                        {
                            return startup::record::publish(root, &links, key, &inputs.fetch);
                        }
                        Ok(None)
                    },
                )?;
                e.insert(installed)
            }
        };
        if std::mem::take(&mut installed.prepared) {
            platform::frame_trace::event(
                "nvn_graphics_pso",
                format_args!(
                    "phase=resident_selected pso={}",
                    installed.pipeline.identity(),
                ),
            );
            self.startup_hits += 1;
            if self.startup_hits.is_power_of_two() {
                eprintln!(
                    "nvn: startup native graphics PSOs consumed by live draws={}",
                    self.startup_hits
                );
            }
        }
        if let (Some(slot), Some(key)) = (retained, retain_key) {
            slot.install(key, installed.clone());
        }

        Ok(DrawPipeline {
            original: installed.pipeline.clone(),
            composite: composite.then_some(installed.effects),
        })
    }
}
