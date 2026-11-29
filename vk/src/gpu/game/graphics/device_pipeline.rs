//! Monolithic pipelines on a caller-owned Vulkan 1.3 device.
use super::{
    GraphicsHeapPlan,
    fixed::{DYNAMIC_RECTANGLES, FixedStorage, GraphicsRecipe},
};
use crate::gpu::{
    descriptor_heap::{MappingInfo, PIPELINE_FLAG},
    shader_module::ShaderModule,
};
use ash::vk;

struct StageSpecialization {
    entries: Vec<vk::SpecializationMapEntry>,
    data: Vec<u8>,
}

impl StageSpecialization {
    fn from_constants(values: &[(u32, u32)]) -> Self {
        let entries = values
            .iter()
            .enumerate()
            .map(|(i, &(constant_id, _))| vk::SpecializationMapEntry {
                constant_id,
                offset: (i * 4) as u32,
                size: 4,
            })
            .collect();
        let data = values
            .iter()
            .flat_map(|&(_, value)| value.to_ne_bytes())
            .collect();
        Self { entries, data }
    }

    fn info(&self) -> vk::SpecializationInfo<'_> {
        vk::SpecializationInfo::default()
            .map_entries(&self.entries)
            .data(&self.data)
    }
}

/// Prepared SPIR-V and 32-bit specialization constants for the `main` entry.
/// A subgroup pin is supplied only for a stage that can request wave32.
pub struct DeviceShaderStage<'a> {
    pub stage: vk::ShaderStageFlags,
    pub spirv: &'a [u32],
    pub specialization: &'a [(u32, u32)],
    pub subgroup32: bool,
    pub full_subgroups: bool,
}

pub struct DeviceGraphicsOptions<'a> {
    pub cache_only: bool,
    pub dynamic_vertex_input: bool,
    /// Core 1.0/1.3 dynamic raster/depth/stencil/input-assembly state is supplied per draw.
    pub dynamic_raster_values: bool,
    /// Enabled VK_EXT_extended_dynamic_state3 features for guest pipelines.
    pub dynamic_state3: super::DynamicState3Caps,
    pub trace_id: Option<usize>,
    /// Bounded diagnostics selected by the original recipe and device owner.
    pub capture: Option<super::DeviceGraphicsCapture<'a>>,
    pub rate_op: Option<vk::FragmentShadingRateCombinerOpKHR>,
    /// Non-null only for set-backed pipelines.
    pub layout: vk::PipelineLayout,
    /// Heap-backed pipelines use the plan and a null Vulkan pipeline layout.
    pub heap: Option<&'a GraphicsHeapPlan>,
    pub samples: vk::SampleCountFlags,
    pub sample_shading: bool,
    /// Zero for non-tessellated pipelines.
    pub patch_control_points: u32,
    /// Stencil write mask and reference are supplied with the draw.
    pub dynamic_stencil_mask: bool,
}

impl Default for DeviceGraphicsOptions<'_> {
    fn default() -> Self {
        Self {
            cache_only: false,
            dynamic_vertex_input: false,
            dynamic_raster_values: false,
            dynamic_state3: super::DynamicState3Caps::default(),
            trace_id: None,
            capture: None,
            rate_op: None,
            layout: vk::PipelineLayout::null(),
            heap: None,
            samples: vk::SampleCountFlags::TYPE_1,
            sample_shading: false,
            patch_control_points: 0,
            dynamic_stencil_mask: false,
        }
    }
}

struct Stage<'a> {
    module: ShaderModule<'a>,
    constants: StageSpecialization,
    subgroup: vk::PipelineShaderStageRequiredSubgroupSizeCreateInfo<'static>,
    stage: vk::ShaderStageFlags,
    subgroup32: bool,
}

impl<'a> Stage<'a> {
    fn new(device: &'a ash::Device, s: &DeviceShaderStage<'a>) -> Result<Self, vk::Result> {
        Ok(Self {
            module: ShaderModule::new(device, s.spirv, false)?,
            constants: StageSpecialization::from_constants(s.specialization),
            subgroup: vk::PipelineShaderStageRequiredSubgroupSizeCreateInfo::default()
                .required_subgroup_size(32),
            stage: s.stage,
            subgroup32: s.subgroup32,
        })
    }

    fn info<'b>(
        module: &'b mut ShaderModule<'_>,
        specialization: &'b vk::SpecializationInfo<'b>,
        stage: vk::ShaderStageFlags,
        subgroup: Option<&'b mut vk::PipelineShaderStageRequiredSubgroupSizeCreateInfo<'_>>,
    ) -> vk::PipelineShaderStageCreateInfo<'b> {
        let mut info = module.stage(stage);
        if specialization.map_entry_count != 0 {
            info = info.specialization_info(specialization);
        }
        if let Some(subgroup) = subgroup {
            info = info.push_next(subgroup);
        }
        info
    }
}

fn pipeline_result(
    device: &ash::Device,
    result: Result<Vec<vk::Pipeline>, (Vec<vk::Pipeline>, vk::Result)>,
) -> Result<vk::Pipeline, vk::Result> {
    match result {
        Ok(pipelines) => Ok(pipelines[0]),
        Err((pipelines, error)) => {
            for handle in pipelines.into_iter().filter(|p| *p != vk::Pipeline::null()) {
                unsafe { device.destroy_pipeline(handle, None) };
            }
            Err(error)
        }
    }
}

/// Create a dynamic-rendering pipeline with dynamic viewport and scissor.
/// Shader modules are transient; the caller owns the returned pipeline and layout.
///
/// # Safety
/// The caller must supply Vulkan-valid, device-qualified state and prepared
/// stages whose interface matches the live layout or heap plan on `device`. Required
/// features must be enabled, including dynamic rendering and, when requested,
/// depth clip control, last provoking vertex, and per-stage subgroup size control.
/// Cache-only creation requires enabled pipeline creation cache control.
/// A diagnostic capture must belong to this same device.
/// Pipeline lifetime and submission synchronization are the caller's responsibility.
pub unsafe fn create_device_graphics(
    device: &ash::Device,
    recipe: &GraphicsRecipe<'_>,
    stages: &[DeviceShaderStage<'_>],
    options: &DeviceGraphicsOptions<'_>,
    artifacts: Option<&super::DeviceArtifacts>,
) -> Result<vk::Pipeline, vk::Result> {
    if options.heap.is_some() != (options.layout == vk::PipelineLayout::null()) {
        return Err(vk::Result::ERROR_INITIALIZATION_FAILED);
    }
    if let Some(plan) = options.heap {
        plan.check_pipeline(device, stages)?;
    }
    let shard = artifacts
        .map(|a| a.shaders(device, stages.iter().map(|s| (s.stage, s.spirv))))
        .transpose()?;
    let source_stages = stages;
    let mut stages = stages
        .iter()
        .map(|s| Stage::new(device, s))
        .collect::<Result<Vec<_>, _>>()?;
    let mesh = stages
        .iter()
        .any(|s| s.stage == vk::ShaderStageFlags::MESH_EXT);
    // Separate backing storage keeps stage pNext chains and the specialization
    // arrays valid throughout pipeline creation.
    let mut specs = stages
        .iter_mut()
        .map(|stage| {
            (
                &mut stage.module,
                stage.constants.info(),
                stage.stage,
                stage.subgroup32.then_some(&mut stage.subgroup),
            )
        })
        .collect::<Vec<_>>();
    let mut mappings = specs
        .iter()
        .map(|(_, _, stage, _)| {
            let mappings = options.heap.map_or(&[][..], |plan| plan.mappings(*stage));
            (!mappings.is_empty()).then(|| MappingInfo::new(mappings))
        })
        .collect::<Vec<_>>();
    let stage_infos = specs
        .iter_mut()
        .zip(&mut mappings)
        .map(|((module, spec, stage, subgroup), mapping)| {
            let mut info = Stage::info(module, spec, *stage, subgroup.as_deref_mut());
            if let Some(mapping) = mapping {
                info = info.push_next(mapping);
            }
            info
        })
        .collect::<Vec<_>>();
    let mut dynamic = DYNAMIC_RECTANGLES.to_vec();
    if options.dynamic_vertex_input {
        dynamic.extend([
            vk::DynamicState::VERTEX_INPUT_EXT,
            vk::DynamicState::VERTEX_INPUT_BINDING_STRIDE,
        ]);
    }
    let eds3 = if options.dynamic_raster_values {
        options.dynamic_state3
    } else {
        super::DynamicState3Caps::default()
    };
    if options.dynamic_raster_values {
        dynamic.extend([
            vk::DynamicState::LINE_WIDTH,
            vk::DynamicState::DEPTH_BIAS,
            vk::DynamicState::BLEND_CONSTANTS,
            vk::DynamicState::DEPTH_BOUNDS,
            vk::DynamicState::STENCIL_COMPARE_MASK,
            vk::DynamicState::STENCIL_REFERENCE,
            vk::DynamicState::STENCIL_WRITE_MASK,
            vk::DynamicState::CULL_MODE,
            vk::DynamicState::FRONT_FACE,
            vk::DynamicState::DEPTH_TEST_ENABLE,
            vk::DynamicState::DEPTH_WRITE_ENABLE,
            vk::DynamicState::DEPTH_COMPARE_OP,
            vk::DynamicState::DEPTH_BOUNDS_TEST_ENABLE,
            vk::DynamicState::STENCIL_TEST_ENABLE,
            vk::DynamicState::STENCIL_OP,
            vk::DynamicState::RASTERIZER_DISCARD_ENABLE,
            vk::DynamicState::DEPTH_BIAS_ENABLE,
        ]);
        if !mesh {
            dynamic.extend([
                vk::DynamicState::PRIMITIVE_TOPOLOGY,
                vk::DynamicState::PRIMITIVE_RESTART_ENABLE,
            ]);
        }
        if eds3.depth_clamp_enable {
            dynamic.push(vk::DynamicState::DEPTH_CLAMP_ENABLE_EXT);
        }
        if eds3.depth_clip_enable {
            dynamic.push(vk::DynamicState::DEPTH_CLIP_ENABLE_EXT);
        }
        if eds3.polygon_mode {
            dynamic.push(vk::DynamicState::POLYGON_MODE_EXT);
        }
        if eds3.rasterization_samples {
            dynamic.push(vk::DynamicState::RASTERIZATION_SAMPLES_EXT);
        }
        if eds3.sample_mask {
            dynamic.push(vk::DynamicState::SAMPLE_MASK_EXT);
        }
        if eds3.alpha_to_coverage_enable {
            dynamic.push(vk::DynamicState::ALPHA_TO_COVERAGE_ENABLE_EXT);
        }
        if eds3.alpha_to_one_enable {
            dynamic.push(vk::DynamicState::ALPHA_TO_ONE_ENABLE_EXT);
        }
        if eds3.logic_op_enable {
            dynamic.push(vk::DynamicState::LOGIC_OP_ENABLE_EXT);
        }
        if eds3.dynamic_color_blend() {
            dynamic.extend([
                vk::DynamicState::COLOR_BLEND_ENABLE_EXT,
                vk::DynamicState::COLOR_BLEND_EQUATION_EXT,
                vk::DynamicState::COLOR_WRITE_MASK_EXT,
            ]);
        }
        if eds3.provoking_vertex_mode {
            dynamic.push(vk::DynamicState::PROVOKING_VERTEX_MODE_EXT);
        }
        if eds3.depth_clip_negative_one_to_one {
            dynamic.push(vk::DynamicState::DEPTH_CLIP_NEGATIVE_ONE_TO_ONE_EXT);
        }
    }
    if options.dynamic_stencil_mask {
        for state in [
            vk::DynamicState::STENCIL_WRITE_MASK,
            vk::DynamicState::STENCIL_REFERENCE,
        ] {
            if !dynamic.contains(&state) {
                dynamic.push(state);
            }
        }
    }
    let static_recipe;
    let recipe = if options.dynamic_vertex_input || options.dynamic_raster_values {
        let mut r = *recipe;
        if options.dynamic_vertex_input {
            r.vertex_bindings = &[];
            r.vertex_attributes = &[];
        }
        if options.dynamic_raster_values {
            if !mesh {
                r.primitive_restart = false;
            }
            r.depth_bounds = None;
            r.raster.discard = false;
            r.raster.cull = vk::CullModeFlags::NONE;
            r.raster.front = vk::FrontFace::COUNTER_CLOCKWISE;
            r.raster.line_width = 1.0;
            r.raster.depth_bias = None;
            r.depth = Default::default();
            r.blend_constants = [0.0; 4];
            if eds3.depth_clamp_enable {
                r.raster.depth_clamp = false;
            }
            if eds3.polygon_mode {
                r.raster.polygon = vk::PolygonMode::FILL;
            }
            if eds3.provoking_vertex_mode {
                r.raster.provoking_vertex_last = false;
            }
            if eds3.depth_clip_negative_one_to_one {
                r.negative_one_to_one = false;
            }
            if eds3.alpha_to_coverage_enable {
                r.alpha_to_coverage = false;
            }
            if eds3.sample_mask {
                r.sample_mask = u32::MAX;
            }
        }
        static_recipe = r;
        &static_recipe
    } else {
        recipe
    };
    let samples = if eds3.rasterization_samples {
        vk::SampleCountFlags::TYPE_1
    } else {
        options.samples
    };
    let mut fixed = FixedStorage::new(recipe, eds3.dynamic_color_blend(), eds3.logic_op_enable);
    let mut fixed = fixed.state(
        recipe,
        samples,
        options.sample_shading,
        options.patch_control_points,
        recipe.negative_one_to_one,
        &dynamic,
    );
    let mut info = fixed.info(&stage_infos, options.layout, mesh);
    if let Some(capture) = options.capture {
        info.flags |= capture.flags();
    }
    if options.cache_only {
        info.flags |= vk::PipelineCreateFlags::FAIL_ON_PIPELINE_COMPILE_REQUIRED;
    }
    let mut rates =
        vk::PipelineFragmentShadingRateStateCreateInfoKHR::default().fragment_size(vk::Extent2D {
            width: 1,
            height: 1,
        });
    if let Some(op) = options.rate_op {
        rates.combiner_ops = [vk::FragmentShadingRateCombinerOpKHR::REPLACE, op];
        info.flags |= vk::PipelineCreateFlags::RENDERING_FRAGMENT_SHADING_RATE_ATTACHMENT_KHR;
        info = info.push_next(&mut rates);
    }
    // Flags2 replaces, rather than augments, flags. Preserve cache-only and
    // rendering and capture flags or a cache probe can compile on the gameplay path.
    let mut flags2 = vk::PipelineCreateFlags2CreateInfoKHR::default().flags(
        vk::PipelineCreateFlags2KHR::from_raw(u64::from(info.flags.as_raw()) | PIPELINE_FLAG),
    );
    if options.heap.is_some() {
        info = info
            .push_next(&mut flags2)
            .flags(vk::PipelineCreateFlags::empty());
    }
    let pipeline = pipeline_result(
        device,
        match &shard {
            Some(job) => job.cache().create_graphics_traced(
                device,
                &[info],
                options.trace_id,
                options.cache_only,
            ),
            None => unsafe {
                device.create_graphics_pipelines(vk::PipelineCache::null(), &[info], None)
            },
        },
    )?;
    if let Some(capture) = options.capture {
        capture.complete(device, pipeline, source_stages, options);
    }
    Ok(pipeline)
}

/// Create a compute pipeline with the same prepared shader ABI as graphics.
/// Create a compute pipeline using its device-qualified driver data when available.
///
/// # Safety
/// The shader must be a Vulkan-valid compute stage for the enabled device
/// features and the live layout on `device`. The configured subgroup and
/// shader workgroup geometry must be compatible. The caller owns pipeline
/// lifetime and synchronization.
/// The optional artifact directory and capture must belong to this device.
/// Cache-only creation requires the enabled pipelineCreationCacheControl feature.
pub unsafe fn create_device_compute_artifact(
    device: &ash::Device,
    layout: vk::PipelineLayout,
    shader: &DeviceShaderStage<'_>,
    artifact: Option<(&super::DeviceArtifacts, &[u8; 32])>,
    cache_only: bool,
    capture: Option<super::DeviceComputeCapture<'_>>,
) -> Result<vk::Pipeline, vk::Result> {
    let shard = artifact.map(|(a, k)| a.job(device, k)).transpose()?;
    let mut s = Stage::new(device, shader)?;
    let spec = s.constants.info();
    let mut stage = Stage::info(
        &mut s.module,
        &spec,
        s.stage,
        s.subgroup32.then_some(&mut s.subgroup),
    );
    if shader.full_subgroups {
        stage.flags |= vk::PipelineShaderStageCreateFlags::REQUIRE_FULL_SUBGROUPS;
    }
    let mut flags = capture.map_or(vk::PipelineCreateFlags::empty(), |c| c.flags());
    if cache_only {
        flags |= vk::PipelineCreateFlags::FAIL_ON_PIPELINE_COMPILE_REQUIRED;
    }
    let info = vk::ComputePipelineCreateInfo::default()
        .flags(flags)
        .stage(stage)
        .layout(layout);
    let pipeline = pipeline_result(
        device,
        match &shard {
            Some(job) => job.cache().create_compute(device, &[info]),
            None => unsafe {
                device.create_compute_pipelines(vk::PipelineCache::null(), &[info], None)
            },
        },
    )?;
    if let Some(capture) = capture {
        capture.complete(pipeline, shader);
    }
    Ok(pipeline)
}
