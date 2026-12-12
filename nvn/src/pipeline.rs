//! Pipeline installation owns the shader ABI; recorded commands retain the installed object.
use crate::{Device, Error, Preparation, context::Context};
use ash::vk::{self, Handle};
use native_vk::graphics::{
    DeviceGraphicsOptions, DeviceShaderStage, GraphicsRecipe, create_device_compute_artifact,
    create_device_graphics,
};
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

pub(crate) type StencilCache =
    std::sync::Mutex<BTreeMap<(i32, i32, u32), std::sync::Weak<Installed>>>;
mod compute_job;
pub use compute_job::ComputeJob;
mod deferred;
mod diagnostic;
pub(crate) mod gpl;
mod layout;
mod prepare_output;
pub use deferred::{GraphicsJob, GraphicsStage};
pub use diagnostic::GraphicsIdentity;
use layout::sets_layout;
pub use prepare_output::{FragmentOutputProfile, GraphicsPriming, PrimedOutput};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BindingLayout {
    /// Only reflected runtime arrays can have a guarded, unaddressable tail.
    pub runtime: bool,
    pub binding: u32,
    pub kind: vk::DescriptorType,
    pub count: u32,
    pub stages: vk::ShaderStageFlags,
}

#[derive(Clone)]
pub struct Pipeline(pub(crate) Arc<Installed>);

/// Creates executables on the game device without borrowing its queue, guest
/// mappings or window. A worker owns its creation call and the returned PSO.
#[derive(Clone)]
pub struct PipelineCompiler(Arc<Context>);
/// Waitable single-producer executable slot. The steady-state hit path is a
/// single Acquire load with no locking; live misses block until the background
/// driver compiler publishes the real handle or error.
pub(crate) struct ExecutableSlot {
    handle: AtomicU64,
    state: Mutex<Option<Result<vk::Pipeline, Error>>>,
    ready: Condvar,
}

impl ExecutableSlot {
    fn new() -> Self {
        Self {
            handle: AtomicU64::new(0),
            state: Mutex::new(None),
            ready: Condvar::new(),
        }
    }

    pub(crate) fn publish(&self, result: Result<vk::Pipeline, Error>, producer: &str) {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        assert!(guard.is_none(), "{producer}");
        if let Ok(handle) = &result {
            let raw = handle.as_raw();
            if raw != 0 {
                self.handle.store(raw, Ordering::Release);
            }
        }
        *guard = Some(result);
        self.ready.notify_all();
    }

    pub(crate) fn publish_if_unset(&self, result: Result<vk::Pipeline, Error>) {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if guard.is_some() {
            return;
        }
        if let Ok(handle) = &result {
            let raw = handle.as_raw();
            if raw != 0 {
                self.handle.store(raw, Ordering::Release);
            }
        }
        *guard = Some(result);
        self.ready.notify_all();
    }

    fn get(&self) -> Result<Option<vk::Pipeline>, Error> {
        let raw = self.handle.load(Ordering::Acquire);
        if raw != 0 {
            return Ok(Some(vk::Pipeline::from_raw(raw)));
        }
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
            .transpose()
    }

    fn wait(&self, pso: usize) -> Result<vk::Pipeline, Error> {
        let raw = self.handle.load(Ordering::Acquire);
        if raw != 0 {
            return Ok(vk::Pipeline::from_raw(raw));
        }
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(result) = guard.as_ref() {
            return result.clone();
        }
        let _span = platform::frame_trace::Span::begin("pipeline_wait", format_args!("pso={pso}"));
        loop {
            if let Some(result) = guard.as_ref() {
                return result.clone();
            }
            guard = self.ready.wait(guard).unwrap_or_else(|p| p.into_inner());
        }
    }

    fn is_installed(&self) -> bool {
        self.handle.load(Ordering::Acquire) != 0
    }

    fn take_handle(&mut self) -> Option<vk::Pipeline> {
        let raw = self.handle.swap(0, Ordering::AcqRel);
        if raw != 0 {
            return Some(vk::Pipeline::from_raw(raw));
        }
        match self.state.get_mut().unwrap_or_else(|p| p.into_inner()).take() {
            Some(Ok(handle)) if handle != vk::Pipeline::null() => Some(handle),
            _ => None,
        }
    }
}

pub(crate) struct Installed {
    pub heap: Option<Arc<crate::descriptor::HeapPlan>>,
    pub output: Option<crate::output::Output>,
    pub ctx: Arc<Context>,
    executable: ExecutableSlot,
    pub layout: vk::PipelineLayout,
    pub set: vk::DescriptorSetLayout,
    pub bindings: BTreeMap<u32, BindingLayout>,
    pub sampled_stages: vk::PipelineStageFlags2,
    pub point: vk::PipelineBindPoint,
    pub stages: vk::ShaderStageFlags,
    pub dynamic_vertex_input: bool,
    pub raster_values: Option<crate::draw::RasterDeclaration>,
    pub(crate) compute_fingerprint: Option<[u8; 32]>,
    pub(crate) graphics_fingerprint: Option<[u8; 8]>,
    shader_identities: OnceLock<Box<diagnostic::Identities>>,
}
impl Drop for Installed {
    fn drop(&mut self) {
        unsafe {
            if let Some(handle) = self.executable.take_handle() {
                self.ctx.vk.destroy_pipeline(handle, None);
            }
            if self.heap.is_none() {
                self.ctx.vk.destroy_pipeline_layout(self.layout, None);
                self.ctx.vk.destroy_descriptor_set_layout(self.set, None);
            }
        }
    }
}
impl Pipeline {
    pub fn identity(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }

    pub(crate) fn executable(&self) -> Result<Option<vk::Pipeline>, Error> {
        self.0.executable.get()
    }

    pub(crate) fn wait_executable(&self) -> Result<vk::Pipeline, Error> {
        self.0.executable.wait(self.identity())
    }

    /// Successful installation is permanent. A false result may still be
    /// pending or failed; the consumer must observe the original verdict.
    pub fn installed(&self) -> bool {
        self.0.executable.is_installed()
    }

    /// Pre-validate `draw` against this graphics pipeline on preparation workers.
    pub fn validate_draw(&self, draw: &crate::Draw) -> Result<(), Error> {
        let installed = &self.0;
        let output = installed
            .output
            .as_ref()
            .ok_or(Error::Invalid("graphics draw requires graphics pipeline"))?;
        draw.check()?;
        output.check(draw, installed)?;
        if let Some((decl, values)) = installed.raster_values.zip(draw.raster_values.as_ref()) {
            decl.check(values, &installed.ctx.caps)?;
        }
        Ok(())
    }
}
impl Device {
    pub fn pipeline_compiler(&self) -> PipelineCompiler {
        self.preparation.pipeline_compiler()
    }

    pub fn compute_artifact(
        &self,
        shader: &DeviceShaderStage<'_>,
        bindings: &[BindingLayout],
        fingerprint: &[u8; 32],
    ) -> Result<Pipeline, Error> {
        self.pipeline_compiler()
            .compute_artifact(shader, bindings, fingerprint)
    }

    pub fn graphics(
        &self,
        recipe: &GraphicsRecipe<'_>,
        stages: &[DeviceShaderStage<'_>],
        bindings: &[BindingLayout],
        samples: vk::SampleCountFlags,
        sample_shading: bool,
        patch_control_points: u32,
    ) -> Result<Pipeline, Error> {
        self.pipeline_compiler().graphics(
            recipe,
            stages,
            bindings,
            samples,
            sample_shading,
            patch_control_points,
            vk::FragmentShadingRateCombinerOpKHR::REPLACE,
        )
    }

    pub fn set_pipeline_cache_directory(
        &mut self,
        path: &std::path::Path,
        play: bool,
    ) -> Result<(), Error> {
        let ctx = self.context();
        let artifacts = unsafe {
            native_vk::graphics::DeviceArtifacts::new(&ctx.instance, ctx.physical, path, play)
        };
        ctx.artifacts
            .set(artifacts)
            .map_err(|_| Error::Invalid("pipeline cache directory already installed"))
    }
}

impl Preparation {
    pub fn pipeline_compiler(&self) -> PipelineCompiler {
        PipelineCompiler(self.context().clone())
    }

    pub fn compute_artifact(
        &self,
        shader: &DeviceShaderStage<'_>,
        bindings: &[BindingLayout],
        fingerprint: &[u8; 32],
    ) -> Result<Pipeline, Error> {
        self.pipeline_compiler()
            .compute_artifact(shader, bindings, fingerprint)
    }
}

impl PipelineCompiler {
    pub(crate) fn on(ctx: &Arc<Context>) -> Self {
        Self(ctx.clone())
    }

    pub(crate) fn context(&self) -> &Arc<Context> {
        &self.0
    }

    pub fn caps(&self) -> &crate::GpuCaps {
        &self.0.caps
    }

    /// The persistent Vulkan artifact owner, distinct from installed device
    /// pipelines. Startup may verify and reuse exact producer domains here.
    pub fn driver_artifacts(&self) -> Option<&native_vk::graphics::DeviceArtifacts> {
        self.0.artifacts.get()
    }

    fn layout(
        &self,
        bindings: &[BindingLayout],
        point: vk::PipelineBindPoint,
        stages: vk::ShaderStageFlags,
        output: Option<crate::output::Output>,
        dynamic_vertex_input: bool,
        heap_route: bool,
        raster_values: Option<crate::draw::RasterDeclaration>,
    ) -> Result<Pipeline, Error> {
        let ctx = &self.0;
        let mut slots = BTreeMap::new();
        for &b in bindings {
            if (b.count == 0) != (heap_route && b.runtime)
                || b.stages.is_empty()
                || !stages.contains(b.stages)
                || slots.insert(b.binding, b).is_some()
            {
                return Err(Error::Invalid("invalid pipeline descriptor slot"));
            }
        }
        let heap = if heap_route {
            Some(ctx.heap_plans.get(ctx, &slots)?)
        } else {
            None
        };
        let (set, layout) = if heap.is_some() {
            (vk::DescriptorSetLayout::null(), vk::PipelineLayout::null())
        } else {
            sets_layout(ctx, &slots, stages)?
        };
        let mut sampled_stages = vk::PipelineStageFlags2::empty();
        let all_shaders = crate::texture::shader_stages(&ctx.caps);
        let stage_map = [
            (vk::ShaderStageFlags::VERTEX, vk::PipelineStageFlags2::VERTEX_SHADER),
            (
                vk::ShaderStageFlags::TESSELLATION_CONTROL,
                vk::PipelineStageFlags2::TESSELLATION_CONTROL_SHADER,
            ),
            (
                vk::ShaderStageFlags::TESSELLATION_EVALUATION,
                vk::PipelineStageFlags2::TESSELLATION_EVALUATION_SHADER,
            ),
            (vk::ShaderStageFlags::GEOMETRY, vk::PipelineStageFlags2::GEOMETRY_SHADER),
            (vk::ShaderStageFlags::FRAGMENT, vk::PipelineStageFlags2::FRAGMENT_SHADER),
            (vk::ShaderStageFlags::COMPUTE, vk::PipelineStageFlags2::COMPUTE_SHADER),
            (vk::ShaderStageFlags::TASK_EXT, vk::PipelineStageFlags2::TASK_SHADER_EXT),
            (vk::ShaderStageFlags::MESH_EXT, vk::PipelineStageFlags2::MESH_SHADER_EXT),
        ];
        for b in slots
            .values()
            .filter(|b| b.kind == vk::DescriptorType::SAMPLED_IMAGE)
        {
            if b.stages.contains(vk::ShaderStageFlags::ALL) {
                sampled_stages |= all_shaders;
            } else {
                if b.stages.contains(vk::ShaderStageFlags::ALL_GRAPHICS) {
                    sampled_stages |= all_shaders & !vk::PipelineStageFlags2::COMPUTE_SHADER;
                }
                for &(src, dst) in &stage_map {
                    if b.stages.contains(src) {
                        sampled_stages |= dst;
                    }
                }
            }
        }
        sampled_stages &= all_shaders;
        Ok(Pipeline(Arc::new(Installed {
            heap,
            ctx: ctx.clone(),
            executable: ExecutableSlot::new(),
            layout,
            set,
            bindings: slots,
            sampled_stages,
            point,
            stages,
            dynamic_vertex_input,
            raster_values,
            compute_fingerprint: None,
            graphics_fingerprint: None,
            shader_identities: OnceLock::new(),
            output,
        })))
    }
    pub fn compute_artifact(
        &self,
        shader: &DeviceShaderStage<'_>,
        bindings: &[BindingLayout],
        fingerprint: &[u8; 32],
    ) -> Result<Pipeline, Error> {
        self.create_compute(shader, bindings, fingerprint, false)
    }

    /// May restore a real executable under memory pressure, but may not
    /// enter the driver's cold compiler. A miss has no executable to install.
    pub fn try_cached_compute_artifact(
        &self,
        shader: &DeviceShaderStage<'_>,
        bindings: &[BindingLayout],
        fingerprint: &[u8; 32],
    ) -> Result<Option<Pipeline>, Error> {
        if !self.caps().pipeline_cache_control {
            return Ok(None);
        }
        match self.create_compute(shader, bindings, fingerprint, true) {
            Ok(pipeline) => Ok(Some(pipeline)),
            Err(Error::Vulkan(vk::Result::PIPELINE_COMPILE_REQUIRED)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn create_compute(
        &self,
        shader: &DeviceShaderStage<'_>,
        bindings: &[BindingLayout],
        fingerprint: &[u8; 32],
        cache_only: bool,
    ) -> Result<Pipeline, Error> {
        let (pipeline, job) =
            self.defer_compute_artifact(shader.spirv, shader, bindings, fingerprint)?;
        job.install(cache_only)?;
        Ok(pipeline)
    }
    pub fn graphics(
        &self,
        recipe: &GraphicsRecipe<'_>,
        stages: &[DeviceShaderStage<'_>],
        bindings: &[BindingLayout],
        samples: vk::SampleCountFlags,
        sample_shading: bool,
        patch_control_points: u32,
        rate_op: vk::FragmentShadingRateCombinerOpKHR,
    ) -> Result<Pipeline, Error> {
        self.create_graphics(
            recipe,
            stages,
            &[],
            bindings,
            samples,
            sample_shading,
            patch_control_points,
            rate_op,
            false,
            None,
            false,
            false,
        )
        .map(|(pipeline, _)| pipeline)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn guest_graphics(
        &self,
        recipe: &GraphicsRecipe<'_>,
        stages: &[DeviceShaderStage<'_>],
        stage_fingerprints: &[[u8; 32]],
        bindings: &[BindingLayout],
        samples: vk::SampleCountFlags,
        rate_op: vk::FragmentShadingRateCombinerOpKHR,
        identity: Option<GraphicsIdentity>,
    ) -> Result<Pipeline, Error> {
        self.create_graphics(
            recipe,
            stages,
            stage_fingerprints,
            bindings,
            samples,
            false,
            0,
            rate_op,
            true,
            identity,
            false,
            false,
        )
        .map(|(pipeline, _)| pipeline)
    }

    pub fn prewarm_graphics_stage(
        &self,
        stage: &DeviceShaderStage<'_>,
        fingerprint: [u8; 32],
        bindings: &[BindingLayout],
    ) -> Result<gpl::StageLibrary, Error> {
        self.0.gpl.prewarm_stage(
            &self.0,
            std::slice::from_ref(stage),
            Some(fingerprint),
            bindings,
            None,
        )
    }

    /// Whether the live device has a persistent driver cache owner and
    /// supports Vulkan's no-compile cache probe.
    pub fn has_graphics_stage_cache(&self) -> bool {
        self.0.artifacts.get().is_some() && self.0.caps.pipeline_cache_control
    }

    /// Probe whether a stage library is already cached without compiling.
    /// Returns `Ok(Some(Cached | Skipped))` if no driver compile is needed,
    /// or `Ok(None)` when a real compile is required.
    pub fn probe_graphics_stage_cache(
        &self,
        stages: &[DeviceShaderStage<'_>],
        bindings: &[BindingLayout],
        rate_op: Option<vk::FragmentShadingRateCombinerOpKHR>,
    ) -> Result<Option<gpl::StageLibrary>, Error> {
        self.0
            .gpl
            .probe_stage_cache(&self.0, stages, bindings, rate_op)
    }

    /// Prepare one independent stage or exact Task+Mesh pre-raster library
    /// without installing a device-lifetime handle.
    pub fn prepare_graphics_stage_cache(
        &self,
        stages: &[DeviceShaderStage<'_>],
        bindings: &[BindingLayout],
        rate_op: Option<vk::FragmentShadingRateCombinerOpKHR>,
    ) -> Result<gpl::StageLibrary, Error> {
        self.0
            .gpl
            .prewarm_stage(&self.0, stages, None, bindings, rate_op)
    }

    pub(crate) fn stencil_mask(
        &self,
        depth_format: vk::Format,
        stencil_format: vk::Format,
        samples: vk::SampleCountFlags,
    ) -> Result<Pipeline, Error> {
        let key = (
            depth_format.as_raw(),
            stencil_format.as_raw(),
            samples.as_raw(),
        );
        if let Some(found) = self
            .0
            .stencil_pipelines
            .lock()
            .map_err(|_| Error::Invalid("stencil clear pipeline cache"))?
            .get(&key)
            .and_then(|cached| cached.upgrade())
        {
            return Ok(Pipeline(found));
        }
        let face = vk::StencilOpState::default()
            .fail_op(vk::StencilOp::KEEP)
            .pass_op(vk::StencilOp::REPLACE)
            .depth_fail_op(vk::StencilOp::KEEP)
            .compare_op(vk::CompareOp::ALWAYS)
            .compare_mask(0xff)
            .write_mask(0xff)
            .reference(0);
        let recipe = crate::stencil_clear::recipe(depth_format, stencil_format, face);
        let (vertex, fragment) = crate::stencil_clear::shader_words();
        let stages = crate::stencil_clear::stages(&vertex, &fragment);
        let (pipeline, _) = self.create_graphics(
            &recipe,
            &stages,
            &[],
            &[],
            samples,
            false,
            0,
            vk::FragmentShadingRateCombinerOpKHR::KEEP,
            false,
            None,
            true,
            false,
        )?;
        self.0
            .stencil_pipelines
            .lock()
            .map_err(|_| Error::Invalid("stencil clear pipeline cache"))?
            .insert(key, Arc::downgrade(&pipeline.0));
        Ok(pipeline)
    }

    #[allow(clippy::too_many_arguments)]
    fn create_graphics(
        &self,
        recipe: &GraphicsRecipe<'_>,
        stages: &[DeviceShaderStage<'_>],
        stage_fingerprints: &[[u8; 32]],
        bindings: &[BindingLayout],
        samples: vk::SampleCountFlags,
        sample_shading: bool,
        patch_control_points: u32,
        rate_op: vk::FragmentShadingRateCombinerOpKHR,
        guest: bool,
        identity: Option<GraphicsIdentity>,
        dynamic_stencil_mask: bool,
        cache_only: bool,
    ) -> Result<(Pipeline, Option<gpl::Libraries>), Error> {
        let flags = stages
            .iter()
            .map(|s| s.stage)
            .fold(vk::ShaderStageFlags::empty(), |mask, s| mask | s);
        let mut pipeline = self.graphics_layout(recipe, bindings, flags, samples, guest)?;
        if !stage_fingerprints.is_empty()
            && let Some(fp) = select_graphics_fingerprint(
                stages
                    .iter()
                    .zip(stage_fingerprints.iter())
                    .map(|(s, fp)| (s.stage, fp)),
            )
        {
            Arc::get_mut(&mut pipeline.0)
                .expect("fresh graphics pipeline")
                .graphics_fingerprint = Some(fp);
        }
        if let Some(identity) = identity {
            pipeline.retain_graphics_identity(identity);
        }
        let mut options = graphics_options(
            &pipeline,
            samples,
            sample_shading,
            patch_control_points,
            rate_op,
            dynamic_stencil_mask,
        );
        options.cache_only = cache_only;
        let (result, parts) = if gpl::GplCache::eligible(
            &self.0,
            &pipeline.0,
            stages,
            stage_fingerprints,
            &options,
        ) {
            let linked = self.0.gpl.create_or_link(
                &self.0,
                &pipeline.0,
                recipe,
                stages,
                stage_fingerprints,
                &options,
                cache_only,
            )?;
            (linked.executable, Some(linked.libraries))
        } else {
            (
                unsafe {
                    create_device_graphics(
                        &self.0.vk,
                        recipe,
                        stages,
                        &options,
                        self.0.artifacts.get(),
                    )
                }?,
                None,
            )
        };
        let route = if parts.is_some() {
            "gpl_fast_link"
        } else {
            "monolithic"
        };
        pipeline.trace_execution_create(result, route, cache_only);
        pipeline
            .0
            .executable
            .publish(Ok(result), "one graphics producer");
        Ok((pipeline, parts))
    }

    fn graphics_layout(
        &self,
        recipe: &GraphicsRecipe<'_>,
        bindings: &[BindingLayout],
        flags: vk::ShaderStageFlags,
        samples: vk::SampleCountFlags,
        guest: bool,
    ) -> Result<Pipeline, Error> {
        if recipe.negative_one_to_one && !self.caps().depth_clip_control
            || recipe.raster.provoking_vertex_last && !self.caps().provoking_last
        {
            return Err(Error::Invalid("requested raster extension not enabled"));
        }
        if recipe.depth_bounds.is_some() && self.caps().core.depth_bounds == 0 {
            return Err(Error::Invalid("Vulkan depth bounds test not enabled"));
        }
        use vk::ShaderStageFlags as S;
        let mesh = flags.contains(S::MESH_EXT);
        let supported = if mesh {
            self.caps().mesh_shader
                && (S::MESH_EXT | S::TASK_EXT | S::FRAGMENT).contains(flags)
                && (!flags.contains(S::TASK_EXT) || self.caps().task_shader)
        } else {
            flags.contains(S::VERTEX) && S::ALL_GRAPHICS.contains(flags)
        };
        if !supported {
            return Err(Error::Invalid("unsupported graphics stage combination"));
        }
        self.layout(
            bindings,
            vk::PipelineBindPoint::GRAPHICS,
            flags,
            Some(crate::output::Output::new(recipe, samples)),
            guest && !mesh && self.caps().dynamic_vertex_input,
            guest && self.caps().graphics_descriptor_heap,
            guest.then(|| {
                crate::draw::RasterDeclaration::new(
                    mesh,
                    self.caps().dynamic_state3,
                    self.caps().fragment_rates.is_some(),
                )
            }),
        )
    }
}

fn graphics_options(
    pipeline: &Pipeline,
    samples: vk::SampleCountFlags,
    sample_shading: bool,
    patch_control_points: u32,
    rate_op: vk::FragmentShadingRateCombinerOpKHR,
    dynamic_stencil_mask: bool,
) -> DeviceGraphicsOptions<'_> {
    DeviceGraphicsOptions {
        heap: pipeline.0.heap.as_ref().map(|plan| &plan.vk),
        dynamic_vertex_input: pipeline.0.dynamic_vertex_input,
        dynamic_raster_values: pipeline.0.raster_values.is_some(),
        dynamic_state3: if pipeline.0.raster_values.is_some() {
            pipeline.0.ctx.caps.dynamic_state3
        } else {
            native_vk::graphics::DynamicState3Caps::default()
        },
        dynamic_fragment_shading_rate: pipeline.0.raster_values.is_some()
            && pipeline.0.ctx.caps.fragment_rates.is_some(),
        trace_id: Some(pipeline.identity()),
        capture: pipeline.graphics_capture(),
        layout: pipeline.0.layout,
        samples,
        sample_shading,
        patch_control_points,
        rate_op: (rate_op != vk::FragmentShadingRateCombinerOpKHR::KEEP).then_some(rate_op),
        cache_only: false,
        dynamic_stencil_mask,
    }
}

fn select_graphics_fingerprint<'a>(
    stages: impl Iterator<Item = (vk::ShaderStageFlags, &'a [u8; 32])>,
) -> Option<[u8; 8]> {
    let mut best: Option<(u8, [u8; 8])> = None;
    for (stage, fp) in stages {
        let rank = match stage {
            vk::ShaderStageFlags::FRAGMENT => 0,
            vk::ShaderStageFlags::MESH_EXT => 1,
            vk::ShaderStageFlags::VERTEX => 2,
            _ => 3,
        };
        if best.is_none_or(|(best_rank, _)| rank < best_rank) {
            best = Some((rank, fp[..8].try_into().unwrap()));
        }
    }
    best.map(|(_, fp)| fp)
}
