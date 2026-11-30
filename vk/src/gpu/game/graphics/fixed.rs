//! Fixed-function graphics recipe and its Vulkan dynamic-rendering bindings.
use super::{ColorState, DepthState, RasterState};
use ash::vk;

/// Exact fixed-function state selected for a graphics pipeline. Viewport and
/// scissor are dynamic; the attachment entries include any unused slots.
#[derive(Clone, Copy)]
pub struct GraphicsRecipe<'a> {
    pub vertex_bindings: &'a [vk::VertexInputBindingDescription],
    pub vertex_attributes: &'a [vk::VertexInputAttributeDescription],
    pub topology: vk::PrimitiveTopology,
    pub primitive_restart: bool,
    pub raster: RasterState,
    pub depth: DepthState,
    pub depth_bounds: Option<[f32; 2]>,
    pub colors: &'a [ColorState],
    pub depth_format: vk::Format,
    pub stencil_format: vk::Format,
    pub logic_op: Option<vk::LogicOp>,
    pub blend_constants: [f32; 4],
    pub sample_mask: u32,
    pub alpha_to_coverage: bool,
    pub negative_one_to_one: bool,
}

pub(super) const DYNAMIC_RECTANGLES: [vk::DynamicState; 2] =
    [vk::DynamicState::VIEWPORT, vk::DynamicState::SCISSOR];

pub(super) struct FixedStorage {
    pub colors: Vec<vk::Format>,
    pub attachments: Vec<vk::PipelineColorBlendAttachmentState>,
    masks: [u32; 2],
    logic_op: Option<vk::LogicOp>,
    logic_op_enable: bool,
    clip: vk::PipelineViewportDepthClipControlCreateInfoEXT<'static>,
    provoking: vk::PipelineRasterizationProvokingVertexStateCreateInfoEXT<'static>,
}

impl FixedStorage {
    pub fn new(
        recipe: &GraphicsRecipe<'_>,
        dynamic_color_blend: bool,
        dynamic_logic_op_enable: bool,
        dynamic_logic_op: bool,
    ) -> Self {
        Self {
            colors: recipe.colors.iter().map(|c| c.format).collect(),
            attachments: recipe
                .colors
                .iter()
                .map(|c| {
                    if dynamic_color_blend {
                        vk::PipelineColorBlendAttachmentState::default()
                    } else {
                        c.blend
                    }
                })
                .collect(),
            masks: [recipe.sample_mask; 2],
            logic_op: if dynamic_logic_op {
                None
            } else {
                recipe.logic_op
            },
            logic_op_enable: !dynamic_logic_op_enable && recipe.logic_op.is_some(),
            clip: vk::PipelineViewportDepthClipControlCreateInfoEXT::default()
                .negative_one_to_one(recipe.negative_one_to_one),
            provoking: vk::PipelineRasterizationProvokingVertexStateCreateInfoEXT::default()
                .provoking_vertex_mode(vk::ProvokingVertexModeEXT::LAST_VERTEX),
        }
    }

    pub fn state<'a>(
        &'a mut self,
        recipe: &GraphicsRecipe<'a>,
        samples: vk::SampleCountFlags,
        sample_shading: bool,
        patch_control_points: u32,
        depth_clip_control: bool,
        dynamic_states: &'a [vk::DynamicState],
    ) -> FixedState<'a> {
        let vertex = vk::PipelineVertexInputStateCreateInfo::default()
            .vertex_binding_descriptions(recipe.vertex_bindings)
            .vertex_attribute_descriptions(recipe.vertex_attributes);
        let assembly = vk::PipelineInputAssemblyStateCreateInfo::default()
            .topology(recipe.topology)
            .primitive_restart_enable(recipe.primitive_restart);
        let tessellation = vk::PipelineTessellationStateCreateInfo::default()
            .patch_control_points(patch_control_points);
        let mut viewport = vk::PipelineViewportStateCreateInfo::default()
            .viewport_count(1)
            .scissor_count(1);
        if depth_clip_control {
            viewport = viewport.push_next(&mut self.clip);
        }
        let r = &recipe.raster;
        let bias = r.depth_bias.unwrap_or_default();
        let mut raster = vk::PipelineRasterizationStateCreateInfo::default()
            .depth_clamp_enable(r.depth_clamp)
            .rasterizer_discard_enable(r.discard)
            .polygon_mode(r.polygon)
            .cull_mode(r.cull)
            .front_face(r.front)
            .line_width(r.line_width)
            .depth_bias_enable(r.depth_bias.is_some())
            .depth_bias_constant_factor(bias[0])
            .depth_bias_clamp(bias[1])
            .depth_bias_slope_factor(bias[2]);
        if r.provoking_vertex_last {
            raster = raster.push_next(&mut self.provoking);
        }
        let multisample = vk::PipelineMultisampleStateCreateInfo::default()
            .rasterization_samples(samples)
            .sample_shading_enable(sample_shading)
            .min_sample_shading(if sample_shading { 1.0 } else { 0.0 })
            .sample_mask(&self.masks[..samples.as_raw().div_ceil(32) as usize])
            .alpha_to_coverage_enable(recipe.alpha_to_coverage);
        let d = &recipe.depth;
        let [min, max] = recipe.depth_bounds.unwrap_or([0., 1.]);
        let depth = vk::PipelineDepthStencilStateCreateInfo::default()
            .depth_bounds_test_enable(recipe.depth_bounds.is_some())
            .min_depth_bounds(min)
            .max_depth_bounds(max)
            .depth_test_enable(d.test)
            .depth_write_enable(d.write)
            .depth_compare_op(d.compare)
            .stencil_test_enable(d.stencil)
            .front(d.front)
            .back(d.back);
        let blend = vk::PipelineColorBlendStateCreateInfo::default()
            .attachments(&self.attachments)
            .blend_constants(recipe.blend_constants)
            .logic_op_enable(self.logic_op_enable)
            .logic_op(self.logic_op.unwrap_or(vk::LogicOp::COPY));
        let dynamic = vk::PipelineDynamicStateCreateInfo::default().dynamic_states(dynamic_states);
        let rendering = vk::PipelineRenderingCreateInfo::default()
            .color_attachment_formats(&self.colors)
            .depth_attachment_format(recipe.depth_format)
            .stencil_attachment_format(recipe.stencil_format);
        FixedState {
            vertex,
            assembly,
            tessellation,
            viewport,
            raster,
            multisample,
            depth,
            blend,
            dynamic,
            rendering,
            empty_rendering: vk::PipelineRenderingCreateInfo::default(),
        }
    }
}

pub(super) struct FixedState<'a> {
    vertex: vk::PipelineVertexInputStateCreateInfo<'a>,
    assembly: vk::PipelineInputAssemblyStateCreateInfo<'a>,
    tessellation: vk::PipelineTessellationStateCreateInfo<'a>,
    viewport: vk::PipelineViewportStateCreateInfo<'a>,
    raster: vk::PipelineRasterizationStateCreateInfo<'a>,
    multisample: vk::PipelineMultisampleStateCreateInfo<'a>,
    depth: vk::PipelineDepthStencilStateCreateInfo<'a>,
    blend: vk::PipelineColorBlendStateCreateInfo<'a>,
    dynamic: vk::PipelineDynamicStateCreateInfo<'a>,
    rendering: vk::PipelineRenderingCreateInfo<'a>,
    empty_rendering: vk::PipelineRenderingCreateInfo<'a>,
}

impl FixedState<'_> {
    pub fn info<'a>(
        &'a mut self,
        stages: &'a [vk::PipelineShaderStageCreateInfo<'a>],
        layout: vk::PipelineLayout,
        mesh: bool,
    ) -> vk::GraphicsPipelineCreateInfo<'a> {
        let mut info = vk::GraphicsPipelineCreateInfo::default()
            .stages(stages)
            .viewport_state(&self.viewport)
            .rasterization_state(&self.raster)
            .multisample_state(&self.multisample)
            .depth_stencil_state(&self.depth)
            .color_blend_state(&self.blend)
            .dynamic_state(&self.dynamic)
            .layout(layout)
            .push_next(&mut self.rendering);
        if !mesh {
            info = info
                .vertex_input_state(&self.vertex)
                .input_assembly_state(&self.assembly);
            if self.tessellation.patch_control_points != 0 {
                info = info.tessellation_state(&self.tessellation);
            }
        }
        info
    }

    pub fn library_info<'a>(
        &'a mut self,
        part: super::GraphicsLibraryPart,
        stages: &'a [vk::PipelineShaderStageCreateInfo<'a>],
        layout: vk::PipelineLayout,
        mesh: bool,
    ) -> vk::GraphicsPipelineCreateInfo<'a> {
        use super::GraphicsLibraryPart as Part;
        let info = vk::GraphicsPipelineCreateInfo::default()
            .dynamic_state(&self.dynamic)
            .layout(layout);
        match part {
            Part::VertexInput => info
                .vertex_input_state(&self.vertex)
                .input_assembly_state(&self.assembly),
            Part::PreRaster => {
                let mut info = info
                    .stages(stages)
                    .viewport_state(&self.viewport)
                    .rasterization_state(&self.raster)
                    .push_next(&mut self.empty_rendering);
                if !mesh && self.tessellation.patch_control_points != 0 {
                    info = info.tessellation_state(&self.tessellation);
                }
                info
            }
            Part::FragmentShader => info
                .stages(stages)
                .multisample_state(&self.multisample)
                .depth_stencil_state(&self.depth)
                .push_next(&mut self.empty_rendering),
            Part::FragmentOutput => info
                .multisample_state(&self.multisample)
                .color_blend_state(&self.blend)
                .push_next(&mut self.rendering),
        }
    }
}
