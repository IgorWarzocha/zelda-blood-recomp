//! Startup and live drawing install the same device-local graphics executable.
mod authored;
mod live;
mod startup;
pub(in crate::graphics) use authored::AuthoredTarget;
pub(in crate::graphics::guest_commands) use live::Demand;

use super::{
    Assembly, Attachments, BootFault, DeviceModes, GraphicsRead, VertexLayout, fault,
    guest_shaders, raster,
};
use crate::graphics::pipeline_work::Words;
use nvn::{
    BindingLayout, Device, GraphicsJob, GraphicsStage, Pipeline, PipelineCompiler, abi as vk,
    graphics::GraphicsRecipe,
};
use platform::fast_hash::FastHashMap;
use shader::native as n;
use std::{
    path::PathBuf,
    sync::{
        Arc, RwLock,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
};

/// Retained executable slots: vertex, fragment, task, mesh. Unlike guest
/// registers these contain only stages actually consumed by the launch.
pub(super) type StageSet<T> = [Option<T>; 4];

#[derive(Default)]
pub(super) struct Cache {
    installed: RwLock<FastHashMap<Key, Installed>>,
    root: Option<PathBuf>,
    live: live::Compiler,
}

impl Cache {
    pub(super) fn cancel(&self) {
        self.live.cancel();
    }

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
    rate: vk::FragmentShadingRateCombinerOpKHR,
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
    depth_bounds: bool,
    mask: u32,
    coverage: bool,
    clamp: bool,
    discard: bool,
    stencil_write_masks: [u32; 2],
}

impl Fixed {
    #[allow(clippy::too_many_arguments)]
    fn key(
        g: &dyn GraphicsRead,
        topology: vk::PrimitiveTopology,
        _restart: bool,
        samples: vk::SampleCountFlags,
        depth: vk::Format,
        stencil: vk::Format,
        negative: bool,
        caps: &nvn::GpuCaps,
        mesh: bool,
    ) -> Self {
        use super::super::state_objects::{BLEND, COLOR, POLYGON};
        let eds3 = caps.dynamic_state3;
        let dynamic_color_blend = eds3.dynamic_color_blend();
        let raw_color = g.color().unwrap_or(COLOR) & 0xfff;
        // Core 1.3 EDS1/2 makes cull, front-face, depth-bias-enable,
        // depth/stencil enables/ops, depth-bounds-enable, raster discard,
        // stencil write masks, and primitive restart unconditionally dynamic.
        // Topology collapses to its Vulkan topology class unless unrestricted.
        let canonical_topology = if mesh {
            vk::PrimitiveTopology::TRIANGLE_LIST
        } else {
            raster::topology_class(topology, eds3.primitive_topology_unrestricted)
        };
        Self {
            topology: canonical_topology,
            rate: Default::default(),
            restart: false,
            samples: if eds3.rasterization_samples {
                vk::SampleCountFlags::TYPE_1
            } else {
                samples
            },
            depth,
            stencil,
            negative: if eds3.depth_clip_negative_one_to_one {
                false
            } else {
                negative
            },
            blend: if dynamic_color_blend {
                [0; 8]
            } else {
                std::array::from_fn(|i| g.blend(i).unwrap_or(BLEND) & !7)
            },
            color: if dynamic_color_blend && eds3.logic_op_enable && eds3.logic_op {
                0
            } else if dynamic_color_blend {
                raw_color & 0xf00
            } else {
                raw_color
            },
            channel_mask: if dynamic_color_blend {
                0
            } else {
                g.channel_mask().unwrap_or(u32::MAX)
            },
            polygon: if eds3.polygon_mode {
                0
            } else {
                (g.polygon().unwrap_or(POLYGON) >> 3) & 3
            },
            depth_stencil: 0,
            depth_bounds: false,
            mask: if eds3.sample_mask {
                u32::MAX
            } else {
                g.sample_mask().unwrap_or(u32::MAX)
            },
            coverage: if eds3.alpha_to_coverage_enable {
                false
            } else {
                g.alpha_to_coverage().unwrap_or_default()
            },
            clamp: if eds3.depth_clamp_enable {
                false
            } else {
                g.depth_clamp().unwrap_or_default()
            },
            discard: false,
            stencil_write_masks: [0; 2],
        }
    }
}

struct Installed {
    pipeline: Pipeline,
    prepared: AtomicBool,
}

const THREAD_PIPELINE_SETS: usize = 256;
const THREAD_PIPELINE_WAYS: usize = 2;
const THREAD_PIPELINE_LEN: usize = THREAD_PIPELINE_SETS * THREAD_PIPELINE_WAYS;

struct ThreadPipelineEntry {
    cache_ptr: usize,
    hash: u64,
    key: Key,
    pipeline: Pipeline,
}

struct ThreadPipelines {
    entries: Vec<Option<ThreadPipelineEntry>>,
}

impl ThreadPipelines {
    const fn new() -> Self {
        Self {
            entries: Vec::new(),
        }
    }

    #[inline]
    fn ensure_init(&mut self) {
        if self.entries.is_empty() {
            self.entries.resize_with(THREAD_PIPELINE_LEN, || None);
        }
    }
}

thread_local! {
    static THREAD_PIPELINES: std::cell::RefCell<ThreadPipelines> =
        const { std::cell::RefCell::new(ThreadPipelines::new()) };
}

#[inline]
fn pipeline_key_hash(
    cache_ptr: usize,
    stages: &StageSet<[u8; 32]>,
    descriptors: &[BindingLayout],
    fetch: Option<&Fetch>,
    colors: &[vk::Format],
    fixed: &Fixed,
) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = platform::fast_hash::FastHasher::default();
    cache_ptr.hash(&mut h);
    stages.hash(&mut h);
    descriptors.hash(&mut h);
    fetch.hash(&mut h);
    colors.hash(&mut h);
    fixed.hash(&mut h);
    h.finish()
}

#[inline]
fn normalize_fixed(fixed: &mut Fixed, colors_len: usize) {
    if fixed.color == 0 && fixed.channel_mask == 0 && fixed.blend == [0; 8] {
        return;
    }
    for (slot, blend) in fixed.blend.iter_mut().enumerate() {
        if slot >= colors_len {
            *blend = 0;
            fixed.color &= !(1 << slot);
            fixed.channel_mask &= !(15 << (4 * slot));
        } else {
            *blend = raster::blend_equation(fixed.color & (1 << slot) != 0, *blend);
        }
    }
}

/// A draw procedure retains its original installed executable directly.
#[derive(Default)]
pub(super) struct Retained {
    last: Option<(Key, Pipeline)>,
}

impl Retained {
    #[inline]
    fn matches_borrowed(
        &self,
        stages: &StageSet<[u8; 32]>,
        descriptors: &Arc<[BindingLayout]>,
        fetch: Option<&Arc<Fetch>>,
        colors: &Arc<[vk::Format]>,
        fixed: &Fixed,
    ) -> Option<&Pipeline> {
        let (old, pipeline) = self.last.as_ref()?;
        (old.stages == *stages
            && old.fixed == *fixed
            && (Arc::ptr_eq(&old.descriptors, descriptors) || old.descriptors == *descriptors)
            && (Arc::ptr_eq(&old.colors, colors) || old.colors == *colors)
            && match (&old.fetch, fetch) {
                (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
                (None, None) => true,
                _ => false,
            })
        .then_some(pipeline)
    }

    fn install(&mut self, key: Key, pipeline: Pipeline) {
        self.last = Some((key, pipeline));
    }
}

pub(super) struct DrawPipeline {
    pub original: Pipeline,
    pub composite: bool,
}

#[derive(Clone, Copy)]
struct Executable<'a> {
    artifacts: StageSet<&'a Arc<n::Artifact>>,
    bindings: &'a [vk::VertexInputBindingDescription],
    attributes: &'a [vk::VertexInputAttributeDescription],
    graphics: &'a dyn GraphicsRead,
}

impl Key {
    /// Original artifact/recipe names for opt-in GPU or driver diagnostics.
    fn diagnostic(&self, recipe: Option<[u8; 32]>) -> Option<nvn::GraphicsIdentity> {
        static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        if !*ENABLED.get_or_init(|| {
            std::env::var_os("ZELDA_NATIVE_PIPELINE_CAPTURE_RECIPES").is_some()
                || std::env::var_os("ZELDA_RGP_PIPELINE_MAP").is_some()
        }) && !self
            .stages
            .iter()
            .flatten()
            .any(nvn::GraphicsIdentity::execution_selected)
        {
            return None;
        }
        let stages = [
            vk::ShaderStageFlags::VERTEX,
            vk::ShaderStageFlags::FRAGMENT,
            vk::ShaderStageFlags::TASK_EXT,
            vk::ShaderStageFlags::MESH_EXT,
        ];
        Some(nvn::GraphicsIdentity::new(
            stages
                .into_iter()
                .zip(self.stages)
                .filter_map(|(stage, fingerprint)| fingerprint.map(|id| (stage, id))),
            recipe,
        ))
    }

    fn capture_shader_identities(&self, pipeline: &Pipeline) {
        if let Some(identity) = self.diagnostic(None) {
            pipeline.retain_graphics_identity(identity);
        }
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
        normalize_fixed(&mut fixed, colors.len());
        Self {
            stages: artifacts.map(|stage| stage.map(|a| a.fingerprint)),
            descriptors,
            fetch,
            colors,
            fixed,
        }
    }

    fn defer(
        &self,
        device: &PipelineCompiler,
        executable: Executable<'_>,
    ) -> Result<(Pipeline, GraphicsJob<Words>), InstallError> {
        self.prepare(device.caps(), executable, |recipe, shaders| {
            let stages = executable
                .artifacts
                .into_iter()
                .flatten()
                .zip(shaders)
                .map(|(a, s)| GraphicsStage::new(Words(Arc::clone(a)), s, a.fingerprint))
                .collect();
            device
                .defer_graphics(
                    recipe,
                    stages,
                    &self.descriptors,
                    self.fixed.samples,
                    self.fixed.rate,
                )
                .map_err(InstallError::Device)
        })
    }

    fn install(
        &self,
        device: &PipelineCompiler,
        e: Executable<'_>,
        prepared: bool,
        recipe_identity: [u8; 32],
    ) -> Result<Installed, InstallError> {
        let p = &self.fixed;
        let identity = self.diagnostic(Some(recipe_identity));
        let fingerprints: Vec<_> = e
            .artifacts
            .into_iter()
            .flatten()
            .map(|a| a.fingerprint)
            .collect();
        let pipeline = self.prepare(device.caps(), e, |recipe, shaders| {
            device
                .guest_graphics(
                    recipe,
                    shaders,
                    &fingerprints,
                    &self.descriptors,
                    p.samples,
                    p.rate,
                    identity,
                )
                .map_err(InstallError::Device)
        })?;
        Ok(Installed {
            pipeline,
            prepared: AtomicBool::new(prepared),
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
    ) -> Result<R, InstallError> {
        let g = e.graphics;
        let p = &self.fixed;
        let words = e.artifacts[1].map_or(0, |s| s.program.fragment_mask);
        let outputs: [u32; 8] = std::array::from_fn(|i| words >> (4 * i) & 15);
        let (colors, logic_op) =
            raster::output(g, &self.colors, &outputs).map_err(InstallError::State)?;
        // Vulkan ignores input assembly for mesh shaders, but NVN selects
        // depth bias by the *output* primitive even on that route.
        let raster_topology = match e.artifacts[3] {
            Some(mesh) => mesh_primitive(mesh).map_err(InstallError::State)?,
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
            depth_bounds: p.depth_bounds.then(|| {
                g.depth_bounds()
                    .flatten()
                    .expect("keyed depth bounds")
                    .map(f32::from_bits)
            }),
            colors: &colors,
            depth_format: p.depth,
            stencil_format: p.stencil,
            logic_op,
            blend_constants: g.blend_color().unwrap_or_default(),
            sample_mask: p.mask,
            alpha_to_coverage: p.coverage,
            negative_one_to_one: p.negative,
        };
        let shaders = e
            .artifacts
            .into_iter()
            .flatten()
            .map(|s| guest_shaders::device_stage(s, caps))
            .collect::<Vec<_>>();
        start(&recipe, &shaders)
    }
}

#[derive(Debug)]
enum InstallError {
    State(BootFault),
    Device(nvn::Error),
    Startup(BootFault),
}

/// The shader owner recorded this mode when it emitted the module. A mesh
/// without one still fails here, before a pipeline is created.
pub(super) fn mesh_primitive(mesh: &n::Artifact) -> Result<vk::PrimitiveTopology, BootFault> {
    match mesh.mesh_output {
        Some(n::MeshOutput::Points) => Ok(vk::PrimitiveTopology::POINT_LIST),
        Some(n::MeshOutput::Lines) => Ok(vk::PrimitiveTopology::LINE_LIST),
        Some(n::MeshOutput::Triangles) => Ok(vk::PrimitiveTopology::TRIANGLE_LIST),
        None => Err(fault("mesh shader has no output primitive execution mode")),
    }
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
        &self,
        device: &crate::graphics::native_backend::Preparation,
        graphics: &dyn GraphicsRead,
        modes: DeviceModes,
        topology: vk::PrimitiveTopology,
        restart: bool,
        inputs: &VertexLayout,
        attachments: &Attachments,
        assembly: &Assembly,
        scene_enabled: bool,
        rate: vk::FragmentShadingRateCombinerOpKHR,
        template_state: Option<&std::sync::Mutex<super::template::State>>,
    ) -> Result<DrawPipeline, BootFault> {
        let artifacts = assembly
            .stages
            .each_ref()
            .map(|s| s.as_ref().map(|s| &s.artifact));
        let stages = artifacts.map(|stage| stage.map(|a| a.fingerprint));
        let fetch =
            (!device.caps().dynamic_vertex_input && artifacts[0].is_some()).then(|| inputs.fetch());
        let mut fixed = Fixed {
            rate,
            ..Fixed::key(
                graphics,
                topology,
                restart,
                attachments.samples,
                attachments.depth_format,
                attachments.stencil_format,
                modes.negative_one_to_one,
                device.caps(),
                artifacts[3].is_some(),
            )
        };
        normalize_fixed(&mut fixed, attachments.formats.len());
        let composite = scene_enabled
            && assembly.stages[1].as_ref().and_then(|s| s.scene_stage())
                == Some(n::ScenePostprocessStage::Composite);
        let cache_ptr = self as *const Self as usize;
        let hash = pipeline_key_hash(
            cache_ptr,
            &stages,
            &assembly.schema,
            fetch.map(Arc::as_ref),
            &attachments.formats,
            &fixed,
        );
        let base = ((hash as usize) & (THREAD_PIPELINE_SETS - 1)) * THREAD_PIPELINE_WAYS;
        let tls_hit = THREAD_PIPELINES.with(|cell| {
            let mut cache = cell.borrow_mut();
            if cache.entries.is_empty() {
                return None;
            }
            for way in 0..THREAD_PIPELINE_WAYS {
                let idx = base + way;
                if let Some(entry) = &cache.entries[idx]
                    && entry.cache_ptr == cache_ptr
                    && entry.hash == hash
                    && entry.key.stages == stages
                    && entry.key.fixed == fixed
                    && (Arc::ptr_eq(&entry.key.descriptors, &assembly.schema)
                        || entry.key.descriptors == assembly.schema)
                    && (Arc::ptr_eq(&entry.key.colors, &attachments.formats)
                        || entry.key.colors == attachments.formats)
                    && match (&entry.key.fetch, fetch) {
                        (Some(a), Some(b)) => Arc::ptr_eq(a, b) || a == b,
                        (None, None) => true,
                        _ => false,
                    }
                {
                    let hit = entry.pipeline.clone();
                    if way != 0 {
                        cache.entries.swap(base, idx);
                    }
                    return Some(hit);
                }
            }
            None
        });
        if let Some(pipeline) = tls_hit {
            return Ok(DrawPipeline {
                original: pipeline,
                composite,
            });
        }
        if let Some(state_lock) = template_state {
            let guard = state_lock.lock().unwrap();
            if let Some(pipeline) = guard.pipeline.matches_borrowed(
                &stages,
                &assembly.schema,
                fetch,
                &attachments.formats,
                &fixed,
            ) {
                let hit = pipeline.clone();
                let key = guard.pipeline.last.as_ref().unwrap().0.clone();
                drop(guard);
                THREAD_PIPELINES.with(|cell| {
                    let mut cache = cell.borrow_mut();
                    cache.ensure_init();
                    let old = cache.entries[base].replace(ThreadPipelineEntry {
                        cache_ptr,
                        hash,
                        key,
                        pipeline: hit.clone(),
                    });
                    cache.entries[base + 1] = old;
                });
                return Ok(DrawPipeline {
                    original: hit,
                    composite,
                });
            }
        }
        let key = Key {
            stages,
            descriptors: assembly.schema.clone(),
            fetch: fetch.cloned(),
            colors: attachments.formats.clone(),
            fixed,
        };
        let hit = {
            let guard = self.installed.read().unwrap();
            guard.get(&key).map(|installed| {
                if installed.prepared.load(Relaxed) && installed.prepared.swap(false, Relaxed) {
                    platform::frame_trace::event(
                        "nvn_graphics_pso",
                        format_args!(
                            "phase=resident_selected pso={}",
                            installed.pipeline.identity(),
                        ),
                    );
                }
                installed.pipeline.clone()
            })
        };
        let pipeline = if let Some(hit) = hit {
            hit
        } else {
            let mut guard = self.installed.write().unwrap();
            let installed = match guard.entry(key.clone()) {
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
                                return startup::record::publish(
                                    root,
                                    &links,
                                    key,
                                    inputs.fetch(),
                                    graphics,
                                    topology,
                                    restart,
                                    attachments.samples,
                                    modes.negative_one_to_one,
                                );
                            }
                            Ok(None)
                        },
                    )?;
                    e.insert(installed)
                }
            };
            if installed.prepared.load(Relaxed) && installed.prepared.swap(false, Relaxed) {
                platform::frame_trace::event(
                    "nvn_graphics_pso",
                    format_args!(
                        "phase=resident_selected pso={}",
                        installed.pipeline.identity(),
                    ),
                );
            }
            installed.pipeline.clone()
        };
        if let Some(state_lock) = template_state {
            state_lock
                .lock()
                .unwrap()
                .pipeline
                .install(key.clone(), pipeline.clone());
        }
        THREAD_PIPELINES.with(|cell| {
            let mut cache = cell.borrow_mut();
            cache.ensure_init();
            let old = cache.entries[base].replace(ThreadPipelineEntry {
                cache_ptr,
                hash,
                key,
                pipeline: pipeline.clone(),
            });
            cache.entries[base + 1] = old;
        });

        Ok(DrawPipeline {
            original: pipeline,
            composite,
        })
    }
}
