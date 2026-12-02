//! Fixed-function graphics state and texture upload descriptors shared with NVN.
use ash::vk;

#[derive(Clone, Copy, Debug)]
pub struct RasterState {
    pub polygon: vk::PolygonMode,
    pub cull: vk::CullModeFlags,
    pub front: vk::FrontFace,
    pub depth_clamp: bool,
    pub discard: bool,
    pub depth_bias: Option<[f32; 3]>,
    pub line_width: f32,
    pub provoking_vertex_last: bool,
}
impl Default for RasterState {
    fn default() -> Self {
        Self {
            polygon: vk::PolygonMode::FILL,
            cull: vk::CullModeFlags::NONE,
            front: vk::FrontFace::COUNTER_CLOCKWISE,
            depth_clamp: false,
            discard: false,
            depth_bias: None,
            line_width: 1.0,
            provoking_vertex_last: false,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct DepthState {
    pub test: bool,
    pub write: bool,
    pub compare: vk::CompareOp,
    pub stencil: bool,
    pub front: vk::StencilOpState,
    pub back: vk::StencilOpState,
}
impl Default for DepthState {
    fn default() -> Self {
        Self {
            test: false,
            write: false,
            compare: vk::CompareOp::ALWAYS,
            stencil: false,
            front: vk::StencilOpState::default(),
            back: vk::StencilOpState::default(),
        }
    }
}

#[derive(Clone, Copy)]
pub struct ColorState {
    pub format: vk::Format,
    pub blend: vk::PipelineColorBlendAttachmentState,
}

/// Exact native factorization of shader-selected NVN shading-rate palettes.
#[derive(Clone, Copy, Debug)]
pub struct ShadingRateState {
    /// Per-invocation rates for the 16 original primitive palette selectors.
    pub primitive_rates: [u32; 16],
    pub combiner: vk::FragmentShadingRateCombinerOpKHR,
}
impl Default for ShadingRateState {
    fn default() -> Self {
        Self {
            primitive_rates: [0; 16],
            combiner: vk::FragmentShadingRateCombinerOpKHR::REPLACE,
        }
    }
}

pub struct TextureSpec<'a> {
    pub format: vk::Format,
    pub extent: vk::Extent3D,
    pub levels: u32,
    pub layers: u32,
    pub kind: vk::ImageType,
    pub view_kind: vk::ImageViewType,
    pub usage: vk::ImageUsageFlags,
    pub view_formats: &'a [vk::Format],
}

/// Tightly packed, already detiled guest texels. Block-compressed bytes stay compressed.
pub struct TextureUpload<'a> {
    pub level: u32,
    pub layer: u32,
    pub offset: vk::Offset3D,
    pub extent: vk::Extent3D,
    pub bytes: &'a [u8],
}
