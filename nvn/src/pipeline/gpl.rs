//! Cached 4-part Graphics Pipeline Libraries and fast-linking (VK_EXT_graphics_pipeline_library).
use super::*;
use crate::context::Context;
use ash::vk::{self, Handle};
use native_vk::graphics::{
    DeviceGraphicsOptions, DeviceShaderStage, GraphicsLibraryPart, GraphicsRecipe,
    create_device_graphics_fixed_library, create_device_graphics_library,
    link_device_graphics_libraries,
};
use platform::fast_hash::FastHashMap;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

/// Only a successful GPL lookup or creation covers this stage library.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageLibrary {
    Skipped,
    Cached,
    Compiled,
}

struct Slot {
    handle: AtomicU64,
    build: Mutex<()>,
}

impl Slot {
    fn new() -> Self {
        Self {
            handle: AtomicU64::new(0),
            build: Mutex::new(()),
        }
    }
}

struct PartCache<K> {
    entries: Mutex<FastHashMap<K, Arc<Slot>>>,
}

impl<K> Default for PartCache<K> {
    fn default() -> Self {
        Self {
            entries: Mutex::new(FastHashMap::default()),
        }
    }
}

#[derive(Clone, Copy)]
enum HitKind {
    Memory,
    Disk,
    Compiled,
}

impl HitKind {
    fn evidence(self) -> &'static str {
        match self {
            Self::Memory => "retained_library",
            Self::Disk => "cache_only_accepted",
            // A create permitting compilation isn't itself a compiler event.
            Self::Compiled => "create_allowed_compile",
        }
    }
}

impl<K: Eq + std::hash::Hash> PartCache<K> {
    fn get_or_create(
        &self,
        key: K,
        cache_only: bool,
        build: impl FnOnce(bool) -> Result<vk::Pipeline, vk::Result>,
    ) -> Result<(vk::Pipeline, HitKind), vk::Result> {
        let slot = {
            let mut map = self.entries.lock().unwrap_or_else(|p| p.into_inner());
            map.entry(key)
                .or_insert_with(|| Arc::new(Slot::new()))
                .clone()
        };
        let raw = slot.handle.load(Ordering::Acquire);
        if raw != 0 {
            return Ok((vk::Pipeline::from_raw(raw), HitKind::Memory));
        }
        let _guard = slot.build.lock().unwrap_or_else(|p| p.into_inner());
        let raw = slot.handle.load(Ordering::Acquire);
        if raw != 0 {
            return Ok((vk::Pipeline::from_raw(raw), HitKind::Memory));
        }
        let handle = build(cache_only)?;
        slot.handle.store(handle.as_raw(), Ordering::Release);
        let kind = if cache_only {
            HitKind::Disk
        } else {
            HitKind::Compiled
        };
        Ok((handle, kind))
    }

    fn destroy(&self, vk: &ash::Device) {
        let mut map = self.entries.lock().unwrap_or_else(|p| p.into_inner());
        for (_, slot) in map.drain() {
            let raw = slot.handle.swap(0, Ordering::AcqRel);
            if raw != 0 {
                unsafe { vk.destroy_pipeline(vk::Pipeline::from_raw(raw), None) };
            }
        }
    }
}

#[derive(Eq, Hash, PartialEq)]
struct ViKey {
    topology: i32,
    dynamic_vertex_input: bool,
    dynamic_raster_values: bool,
    bindings: Box<[[u32; 3]]>,
    attributes: Box<[[u32; 4]]>,
    primitive_restart: bool,
}

#[derive(Eq, Hash, PartialEq)]
struct StageKey {
    stage: u32,
    fingerprint: [u8; 32],
    specialization: Box<[(u32, u32)]>,
    subgroup32: bool,
    full_subgroups: bool,
}

impl StageKey {
    fn from_stage(stage: &DeviceShaderStage<'_>, fingerprint: [u8; 32]) -> Self {
        Self {
            stage: stage.stage.as_raw(),
            fingerprint,
            specialization: stage.specialization.into(),
            subgroup32: stage.subgroup32,
            full_subgroups: stage.full_subgroups,
        }
    }
}

#[derive(Eq, Hash, PartialEq)]
struct PreRasterKey {
    stages: Box<[StageKey]>,
    bindings: Box<[BindingLayout]>,
    rate_op: Option<i32>,
    patch_control_points: u32,
    depth_clamp: bool,
    polygon: i32,
    provoking_last: bool,
    negative_one_to_one: bool,
}

#[derive(Eq, Hash, PartialEq)]
struct FsKey {
    stage: Option<StageKey>,
    bindings: Box<[BindingLayout]>,
    rate_op: Option<i32>,
    rate_attachment: bool,
    samples: u32,
    sample_shading: bool,
    sample_mask: u32,
    alpha_to_coverage: bool,
    dynamic_stencil_mask: bool,
}

#[derive(Eq, Hash, PartialEq)]
struct FoKey {
    colors: Box<[i32]>,
    depth_format: i32,
    stencil_format: i32,
    samples: u32,
    sample_shading: bool,
    sample_mask: u32,
    alpha_to_coverage: bool,
    logic_op_enable: bool,
    logic_op: Option<i32>,
    static_blends: Box<[[i32; 8]]>,
}

#[derive(Default)]
pub(crate) struct GplCache {
    vi: PartCache<ViKey>,
    pre_raster: PartCache<PreRasterKey>,
    fragment_shader: PartCache<FsKey>,
    fragment_output: PartCache<FoKey>,
    fast_links: AtomicU64,
    cache_only_links: AtomicU64,
    stage_compiles: AtomicU64,
    stage_mem_hits: AtomicU64,
    stage_disk_hits: AtomicU64,
    vi_built: AtomicU64,
    fo_built: AtomicU64,
    logged: AtomicBool,
}

pub(crate) struct Linked {
    pub executable: vk::Pipeline,
    pub libraries: Libraries,
}

/// These objects are owned by the device GPL cache for its lifetime.
pub(crate) struct Libraries {
    pub pre_raster: vk::Pipeline,
    pub fragment: [vk::Pipeline; 2],
}

impl GplCache {
    pub(crate) fn eligible(
        ctx: &Context,
        pipeline: &Installed,
        stages: &[DeviceShaderStage<'_>],
        fingerprints: &[[u8; 32]],
        options: &DeviceGraphicsOptions<'_>,
    ) -> bool {
        ctx.caps.graphics_pipeline_library
            && pipeline.raster_values.is_some()
            && options.capture.is_none()
            && stages.len() == fingerprints.len()
            && !stages.is_empty()
            && pipeline
                .heap
                .as_ref()
                .is_some_and(|h| h.vk.uses_stage_windows())
    }

    pub(crate) fn create_or_link(
        &self,
        ctx: &Context,
        pipeline: &Installed,
        recipe: &GraphicsRecipe<'_>,
        stages: &[DeviceShaderStage<'_>],
        fingerprints: &[[u8; 32]],
        options: &DeviceGraphicsOptions<'_>,
        cache_only: bool,
    ) -> Result<Linked, vk::Result> {
        let mut pre_stages = Vec::with_capacity(stages.len());
        let mut pre_keys = Vec::with_capacity(stages.len());
        let mut fs_stage = None;
        let mut fs_key = None;
        for (stage, &fp) in stages.iter().zip(fingerprints) {
            if stage.stage == vk::ShaderStageFlags::FRAGMENT {
                fs_key = Some(StageKey::from_stage(stage, fp));
                fs_stage = Some(clone_stage(stage));
            } else {
                pre_keys.push(StageKey::from_stage(stage, fp));
                pre_stages.push(clone_stage(stage));
            }
        }
        let mesh = pre_stages
            .iter()
            .any(|s| s.stage == vk::ShaderStageFlags::MESH_EXT);

        let mut pre_slots = BTreeMap::new();
        let mut fs_slots = BTreeMap::new();
        for (&slot, &binding) in &pipeline.bindings {
            if binding.stages == vk::ShaderStageFlags::FRAGMENT {
                fs_slots.insert(slot, binding);
            } else if !binding.stages.contains(vk::ShaderStageFlags::FRAGMENT) {
                pre_slots.insert(slot, binding);
            } else {
                return Err(vk::Result::ERROR_INITIALIZATION_FAILED);
            }
        }
        let pre_bindings: Box<[BindingLayout]> = pre_slots.values().copied().collect();
        let fs_bindings: Box<[BindingLayout]> = fs_slots.values().copied().collect();

        let eds3 = if options.dynamic_raster_values {
            options.dynamic_state3
        } else {
            native_vk::graphics::DynamicState3Caps::default()
        };
        let pre_key = PreRasterKey {
            stages: pre_keys.into_boxed_slice(),
            bindings: pre_bindings,
            rate_op: if options.dynamic_fragment_shading_rate {
                None
            } else {
                options.rate_op.map(|op| op.as_raw())
            },
            patch_control_points: options.patch_control_points,
            depth_clamp: if eds3.depth_clamp_enable {
                false
            } else {
                recipe.raster.depth_clamp
            },
            polygon: if eds3.polygon_mode {
                vk::PolygonMode::FILL.as_raw()
            } else {
                recipe.raster.polygon.as_raw()
            },
            provoking_last: if eds3.provoking_vertex_mode {
                false
            } else {
                recipe.raster.provoking_vertex_last
            },
            negative_one_to_one: if eds3.depth_clip_negative_one_to_one {
                false
            } else {
                recipe.negative_one_to_one
            },
        };
        let fs_key = FsKey {
            stage: fs_key,
            bindings: fs_bindings,
            rate_op: if options.dynamic_fragment_shading_rate {
                None
            } else {
                options.rate_op.map(|op| op.as_raw())
            },
            rate_attachment: options.dynamic_fragment_shading_rate && options.rate_op.is_some(),
            samples: if eds3.rasterization_samples {
                vk::SampleCountFlags::TYPE_1.as_raw()
            } else {
                options.samples.as_raw()
            },
            sample_shading: options.sample_shading,
            sample_mask: if eds3.sample_mask {
                u32::MAX
            } else {
                recipe.sample_mask
            },
            alpha_to_coverage: if eds3.alpha_to_coverage_enable {
                false
            } else {
                recipe.alpha_to_coverage
            },
            dynamic_stencil_mask: options.dynamic_stencil_mask,
        };

        let (pre_lib, pre_hit) = self
            .pre_raster
            .get_or_create(pre_key, cache_only, |probe| {
                let plan = ctx
                    .heap_plans
                    .get(ctx, &pre_slots)
                    .map_err(|_| vk::Result::ERROR_INITIALIZATION_FAILED)?;
                let pre_opts = DeviceGraphicsOptions {
                    cache_only: probe,
                    heap: Some(&plan.vk),
                    layout: vk::PipelineLayout::null(),
                    capture: None,
                    trace_id: None,
                    ..*options
                };
                unsafe {
                    create_device_graphics_library(
                        &ctx.vk,
                        GraphicsLibraryPart::PreRaster,
                        recipe,
                        &pre_stages,
                        &pre_opts,
                        ctx.artifacts.get(),
                    )
                }
            })
            .inspect_err(|&err| {
                if cache_only && err == vk::Result::PIPELINE_COMPILE_REQUIRED {
                    eprintln!(
                        "nvn.gpl_miss part=pre_raster pso={} rate_op={:?} stages={:?}",
                        std::ptr::from_ref(pipeline) as usize,
                        options.rate_op,
                        pipeline.stages,
                    );
                }
            })?;
        self.record_stage_hit(pre_hit);

        let fs_stage_slice: &[DeviceShaderStage<'_>] = match &fs_stage {
            Some(s) => std::slice::from_ref(s),
            None => &[],
        };
        // A depth-only fragment library has zero shader stages, so creating it
        // performs no shader compilation and must not fail cache-only probes.
        let fs_cache_only = cache_only && !fs_stage_slice.is_empty();
        let (fs_lib, fs_hit) = self
            .fragment_shader
            .get_or_create(fs_key, fs_cache_only, |probe| {
                let plan = ctx
                    .heap_plans
                    .get(ctx, &fs_slots)
                    .map_err(|_| vk::Result::ERROR_INITIALIZATION_FAILED)?;
                let fs_opts = DeviceGraphicsOptions {
                    cache_only: probe,
                    heap: Some(&plan.vk),
                    layout: vk::PipelineLayout::null(),
                    capture: None,
                    trace_id: None,
                    ..*options
                };
                unsafe {
                    create_device_graphics_library(
                        &ctx.vk,
                        GraphicsLibraryPart::FragmentShader,
                        recipe,
                        fs_stage_slice,
                        &fs_opts,
                        ctx.artifacts.get(),
                    )
                }
            })
            .inspect_err(|&err| {
                if cache_only && err == vk::Result::PIPELINE_COMPILE_REQUIRED {
                    eprintln!(
                        "nvn.gpl_miss part=fragment_shader pso={} rate_op={:?} stages={:?}",
                        std::ptr::from_ref(pipeline) as usize,
                        options.rate_op,
                        pipeline.stages,
                    );
                }
            })?;
        if !fs_stage_slice.is_empty() {
            self.record_stage_hit(fs_hit);
        }

        let fo_key = FoKey {
            colors: recipe.colors.iter().map(|c| c.format.as_raw()).collect(),
            depth_format: recipe.depth_format.as_raw(),
            stencil_format: recipe.stencil_format.as_raw(),
            samples: if eds3.rasterization_samples {
                vk::SampleCountFlags::TYPE_1.as_raw()
            } else {
                options.samples.as_raw()
            },
            sample_shading: options.sample_shading,
            sample_mask: if eds3.sample_mask {
                u32::MAX
            } else {
                recipe.sample_mask
            },
            alpha_to_coverage: if eds3.alpha_to_coverage_enable {
                false
            } else {
                recipe.alpha_to_coverage
            },
            logic_op_enable: !eds3.logic_op_enable && recipe.logic_op.is_some(),
            logic_op: if eds3.logic_op {
                None
            } else {
                recipe.logic_op.map(|op| op.as_raw())
            },
            static_blends: if eds3.dynamic_color_blend() {
                Box::default()
            } else {
                recipe
                    .colors
                    .iter()
                    .map(|c| {
                        let b = &c.blend;
                        [
                            b.blend_enable as i32,
                            b.src_color_blend_factor.as_raw(),
                            b.dst_color_blend_factor.as_raw(),
                            b.color_blend_op.as_raw(),
                            b.src_alpha_blend_factor.as_raw(),
                            b.dst_alpha_blend_factor.as_raw(),
                            b.alpha_blend_op.as_raw(),
                            b.color_write_mask.as_raw() as i32,
                        ]
                    })
                    .collect()
            },
        };
        let fo_bucket = fixed_bucket(b"gpl-fo01", &fo_key);
        // Fragment-output libraries carry no shader stages; creating one never
        // invokes the shader compiler, while RADV rejects uncached fixed libs
        // under FAIL_ON_PIPELINE_COMPILE_REQUIRED.
        let (fo_lib, fo_hit) = self.fragment_output.get_or_create(fo_key, false, |probe| {
            let fo_opts = DeviceGraphicsOptions {
                cache_only: probe,
                capture: None,
                trace_id: None,
                ..*options
            };
            unsafe {
                create_device_graphics_fixed_library(
                    &ctx.vk,
                    GraphicsLibraryPart::FragmentOutput,
                    recipe,
                    &fo_opts,
                    ctx.artifacts.get(),
                    &fo_bucket,
                )
            }
        })?;
        if !matches!(fo_hit, HitKind::Memory) {
            self.fo_built.fetch_add(1, Ordering::Relaxed);
        }

        let link = |libs: &[vk::Pipeline], vi_hit: Option<HitKind>| {
            let executable =
                unsafe { link_device_graphics_libraries(&ctx.vk, libs, true, cache_only) }
                    .inspect_err(|&err| {
                        if cache_only && err == vk::Result::PIPELINE_COMPILE_REQUIRED {
                            eprintln!(
                                "nvn.gpl_miss part=link pso={} rate_op={:?} stages={:?}",
                                std::ptr::from_ref(pipeline) as usize,
                                options.rate_op,
                                pipeline.stages,
                            );
                        }
                    })?;
            if ctx.renderer.execution_labels().is_some()
                && fingerprints
                    .iter()
                    .any(super::GraphicsIdentity::execution_selected)
            {
                eprintln!(
                    "nvn.rgp_execution phase=link_parts pso={} pipeline=0x{:x} pre={} fs={} fo={} vi={}",
                    std::ptr::from_ref(pipeline) as usize,
                    executable.as_raw(),
                    pre_hit.evidence(),
                    fs_hit.evidence(),
                    fo_hit.evidence(),
                    vi_hit.map_or("-", HitKind::evidence),
                );
            }
            self.fast_links.fetch_add(1, Ordering::Relaxed);
            if cache_only {
                self.cache_only_links.fetch_add(1, Ordering::Relaxed);
            }
            Ok(Linked {
                executable,
                libraries: Libraries {
                    pre_raster: pre_lib,
                    fragment: [fs_lib, fo_lib],
                },
            })
        };
        if mesh {
            return link(&[pre_lib, fs_lib, fo_lib], None);
        }

        let vi_key = ViKey {
            topology: if !options.dynamic_raster_values {
                recipe.topology.as_raw()
            } else if eds3.primitive_topology_unrestricted {
                vk::PrimitiveTopology::TRIANGLE_LIST.as_raw()
            } else {
                canonical_topology_class(recipe.topology).as_raw()
            },
            dynamic_vertex_input: options.dynamic_vertex_input,
            dynamic_raster_values: options.dynamic_raster_values,
            bindings: if options.dynamic_vertex_input {
                Box::default()
            } else {
                recipe
                    .vertex_bindings
                    .iter()
                    .map(|b| [b.binding, b.stride, b.input_rate.as_raw() as u32])
                    .collect()
            },
            attributes: if options.dynamic_vertex_input {
                Box::default()
            } else {
                recipe
                    .vertex_attributes
                    .iter()
                    .map(|a| [a.location, a.binding, a.format.as_raw() as u32, a.offset])
                    .collect()
            },
            primitive_restart: !options.dynamic_raster_values && recipe.primitive_restart,
        };
        let vi_bucket = fixed_bucket(b"gpl-vi01", &vi_key);
        // Seed the same template that this key represents. With dynamic
        // topology, the draw still supplies the actual topology; only the
        // class is required when unrestricted dynamic topology is unavailable.
        let vi_recipe = GraphicsRecipe {
            topology: vk::PrimitiveTopology::from_raw(vi_key.topology),
            ..*recipe
        };
        // Vertex-input libraries carry no shader stages; build directly instead
        // of failing cache-only probes on new fixed-function state.
        let (vi_lib, vi_hit) = self.vi.get_or_create(vi_key, false, |probe| {
            let vi_opts = DeviceGraphicsOptions {
                cache_only: probe,
                capture: None,
                trace_id: None,
                ..*options
            };
            unsafe {
                create_device_graphics_fixed_library(
                    &ctx.vk,
                    GraphicsLibraryPart::VertexInput,
                    &vi_recipe,
                    &vi_opts,
                    ctx.artifacts.get(),
                    &vi_bucket,
                )
            }
        })?;
        if !matches!(vi_hit, HitKind::Memory) {
            self.vi_built.fetch_add(1, Ordering::Relaxed);
        }

        link(&[vi_lib, pre_lib, fs_lib, fo_lib], Some(vi_hit))
    }

    pub(crate) fn probe_stage_cache(
        &self,
        ctx: &Context,
        stages: &[DeviceShaderStage<'_>],
        bindings: &[BindingLayout],
        rate_op: Option<vk::FragmentShadingRateCombinerOpKHR>,
    ) -> Result<Option<StageLibrary>, Error> {
        if !ctx.caps.pipeline_cache_control {
            return Ok(None);
        }
        self.prewarm_stage_inner(ctx, stages, None, bindings, rate_op, false)
    }

    pub(crate) fn prewarm_stage(
        &self,
        ctx: &Context,
        stages: &[DeviceShaderStage<'_>],
        retain_for: Option<[u8; 32]>,
        bindings: &[BindingLayout],
        rate_op: Option<vk::FragmentShadingRateCombinerOpKHR>,
    ) -> Result<StageLibrary, Error> {
        Ok(self
            .prewarm_stage_inner(ctx, stages, retain_for, bindings, rate_op, true)?
            .expect("allow_compile=true always returns Some"))
    }

    fn prewarm_stage_inner(
        &self,
        ctx: &Context,
        stages: &[DeviceShaderStage<'_>],
        retain_for: Option<[u8; 32]>,
        bindings: &[BindingLayout],
        rate_op: Option<vk::FragmentShadingRateCombinerOpKHR>,
        allow_compile: bool,
    ) -> Result<Option<StageLibrary>, Error> {
        if !ctx.caps.graphics_pipeline_library || !ctx.caps.graphics_descriptor_heap {
            return Ok(Some(StageLibrary::Skipped));
        }
        use vk::ShaderStageFlags as S;
        let (part, enabled_stages) = match stages {
            [stage] if matches!(stage.stage, S::VERTEX | S::MESH_EXT) => {
                (GraphicsLibraryPart::PreRaster, stage.stage)
            }
            [stage] if stage.stage == S::FRAGMENT => {
                (GraphicsLibraryPart::FragmentShader, S::FRAGMENT)
            }
            [task, mesh]
                if retain_for.is_none()
                    && task.stage == S::TASK_EXT
                    && mesh.stage == S::MESH_EXT
                    && ctx.caps.task_shader
                    && ctx.caps.mesh_shader =>
            {
                (GraphicsLibraryPart::PreRaster, S::TASK_EXT | S::MESH_EXT)
            }
            _ => return Ok(Some(StageLibrary::Skipped)),
        };
        use vk::FragmentShadingRateCombinerOpKHR as Op;
        if rate_op.is_some_and(|op| {
            ctx.caps.fragment_rates.as_ref().is_none_or(|rates| {
                op != Op::REPLACE
                    && (!rates.nontrivial_combiners || !matches!(op, Op::MIN | Op::MAX))
            })
        }) {
            return Ok(Some(StageLibrary::Skipped));
        }
        let mut slots = BTreeMap::new();
        for &b in bindings {
            if (b.count == 0) != b.runtime
                || !enabled_stages.contains(b.stages)
                || b.stages.as_raw().count_ones() != 1
                || slots.insert(b.binding, b).is_some()
            {
                return Ok(Some(StageLibrary::Skipped));
            }
        }
        let plan = ctx.heap_plans.get(ctx, &slots)?;
        if !plan.vk.uses_stage_windows() {
            return Ok(Some(StageLibrary::Skipped));
        }
        let mesh = enabled_stages.contains(S::MESH_EXT);
        let dynamic_vertex_input = !mesh && ctx.caps.dynamic_vertex_input;
        let eds3 = ctx.caps.dynamic_state3;
        let recipe = GraphicsRecipe {
            vertex_bindings: &[],
            vertex_attributes: &[],
            topology: vk::PrimitiveTopology::TRIANGLE_LIST,
            primitive_restart: false,
            raster: native_vk::graphics::RasterState {
                polygon: vk::PolygonMode::FILL,
                cull: vk::CullModeFlags::NONE,
                front: vk::FrontFace::COUNTER_CLOCKWISE,
                depth_clamp: false,
                discard: false,
                depth_bias: None,
                line_width: 1.0,
                provoking_vertex_last: false,
            },
            depth: native_vk::graphics::DepthState::default(),
            depth_bounds: None,
            colors: &[],
            depth_format: vk::Format::UNDEFINED,
            stencil_format: vk::Format::UNDEFINED,
            logic_op: None,
            blend_constants: [0.0; 4],
            sample_mask: u32::MAX,
            alpha_to_coverage: false,
            negative_one_to_one: false,
        };
        let dynamic_fragment_shading_rate = ctx.caps.fragment_rates.is_some();
        let effective_rate_op = if dynamic_fragment_shading_rate {
            None
        } else {
            rate_op
        };
        let options = DeviceGraphicsOptions {
            cache_only: false,
            dynamic_vertex_input,
            dynamic_raster_values: true,
            dynamic_state3: eds3,
            dynamic_fragment_shading_rate,
            trace_id: None,
            capture: None,
            rate_op: effective_rate_op,
            layout: vk::PipelineLayout::null(),
            heap: Some(&plan.vk),
            samples: vk::SampleCountFlags::TYPE_1,
            sample_shading: false,
            patch_control_points: 0,
            dynamic_stencil_mask: false,
        };
        let create = |cache_only| unsafe {
            create_device_graphics_library(
                &ctx.vk,
                part,
                &recipe,
                stages,
                &DeviceGraphicsOptions {
                    cache_only,
                    ..options
                },
                ctx.artifacts.get(),
            )
        };
        let probe = |cache_only| -> Result<HitKind, vk::Result> {
            let Some(fingerprint) = retain_for else {
                let temporary = create(cache_only)?;
                // No callers have borrowed this handle. The shader bucket's
                // immediate retirement publishes its cache before this returns.
                unsafe { ctx.vk.destroy_pipeline(temporary, None) };
                return Ok(if cache_only {
                    HitKind::Disk
                } else {
                    HitKind::Compiled
                });
            };
            let stage = &stages[0]; // Only independent stages can be retained here.
            let sorted_bindings: Box<[BindingLayout]> = slots.values().copied().collect();
            let res = match part {
                GraphicsLibraryPart::PreRaster => {
                    let key = PreRasterKey {
                        stages: vec![StageKey::from_stage(stage, fingerprint)].into_boxed_slice(),
                        bindings: sorted_bindings,
                        rate_op: effective_rate_op.map(|op| op.as_raw()),
                        patch_control_points: 0,
                        depth_clamp: false,
                        polygon: vk::PolygonMode::FILL.as_raw(),
                        provoking_last: false,
                        negative_one_to_one: false,
                    };
                    self.pre_raster.get_or_create(key, cache_only, create)
                }
                GraphicsLibraryPart::FragmentShader => {
                    let key = FsKey {
                        stage: Some(StageKey::from_stage(stage, fingerprint)),
                        bindings: sorted_bindings,
                        rate_op: effective_rate_op.map(|op| op.as_raw()),
                        rate_attachment: false,
                        samples: vk::SampleCountFlags::TYPE_1.as_raw(),
                        sample_shading: false,
                        sample_mask: u32::MAX,
                        alpha_to_coverage: false,
                        dynamic_stencil_mask: false,
                    };
                    self.fragment_shader.get_or_create(key, cache_only, create)
                }
                _ => unreachable!(),
            };
            res.map(|(_, hit)| hit)
        };
        if ctx.caps.pipeline_cache_control {
            match probe(true) {
                Ok(hit) => {
                    self.record_stage_hit(hit);
                    return Ok(Some(StageLibrary::Cached));
                }
                Err(vk::Result::PIPELINE_COMPILE_REQUIRED) => {
                    if !allow_compile {
                        return Ok(None);
                    }
                }
                Err(error) => return Err(error.into()),
            }
        }
        if !allow_compile {
            return Ok(None);
        }
        let hit = probe(false)?;
        self.record_stage_hit(hit);
        Ok(Some(match hit {
            HitKind::Compiled => StageLibrary::Compiled,
            _ => StageLibrary::Cached,
        }))
    }

    fn record_stage_hit(&self, hit: HitKind) {
        match hit {
            HitKind::Memory => {
                self.stage_mem_hits.fetch_add(1, Ordering::Relaxed);
            }
            HitKind::Disk => {
                self.stage_disk_hits.fetch_add(1, Ordering::Relaxed);
            }
            HitKind::Compiled => {
                self.stage_compiles.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    pub(crate) fn log_stats(&self) {
        if self.logged.swap(true, Ordering::AcqRel) {
            return;
        }
        let fast_links = self.fast_links.load(Ordering::Relaxed);
        let cache_only_links = self.cache_only_links.load(Ordering::Relaxed);
        let stage_compiles = self.stage_compiles.load(Ordering::Relaxed);
        let stage_mem_hits = self.stage_mem_hits.load(Ordering::Relaxed);
        let stage_disk_hits = self.stage_disk_hits.load(Ordering::Relaxed);
        let vi = self.vi_built.load(Ordering::Relaxed);
        let fo = self.fo_built.load(Ordering::Relaxed);
        if fast_links != 0 || stage_compiles != 0 || stage_mem_hits != 0 || stage_disk_hits != 0 {
            eprintln!(
                "nvn.gpl_stats fast_links={fast_links} stage_compiles={stage_compiles} stage_mem_hits={stage_mem_hits} stage_disk_hits={stage_disk_hits} vi={vi} fo={fo} cache_only_links={cache_only_links}"
            );
        }
    }

    pub(crate) fn destroy(&self, vk: &ash::Device) {
        self.log_stats();
        self.vi.destroy(vk);
        self.pre_raster.destroy(vk);
        self.fragment_shader.destroy(vk);
        self.fragment_output.destroy(vk);
    }
}

fn clone_stage<'a>(stage: &DeviceShaderStage<'a>) -> DeviceShaderStage<'a> {
    DeviceShaderStage {
        stage: stage.stage,
        spirv: stage.spirv,
        specialization: stage.specialization,
        subgroup32: stage.subgroup32,
        full_subgroups: stage.full_subgroups,
    }
}

fn canonical_topology_class(topology: vk::PrimitiveTopology) -> vk::PrimitiveTopology {
    use vk::PrimitiveTopology as T;
    match topology {
        T::PATCH_LIST => T::PATCH_LIST,
        T::POINT_LIST => T::POINT_LIST,
        T::LINE_LIST
        | T::LINE_STRIP
        | T::LINE_LIST_WITH_ADJACENCY
        | T::LINE_STRIP_WITH_ADJACENCY => T::LINE_LIST,
        _ => T::TRIANGLE_LIST,
    }
}

fn fixed_bucket(namespace: &[u8; 8], interface: &impl std::hash::Hash) -> [u8; 32] {
    use std::hash::{DefaultHasher, Hasher};
    let mut hash = DefaultHasher::new();
    interface.hash(&mut hash);
    let mut bucket = [0; 32];
    bucket[..8].copy_from_slice(namespace);
    bucket[8..16].copy_from_slice(&hash.finish().to_le_bytes());
    bucket
}
