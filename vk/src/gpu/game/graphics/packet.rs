use super::super::BufferBinding;
use ash::vk;

pub struct ShaderStage<'a> {
    pub stage: vk::ShaderStageFlags,
    pub spirv: &'a [u32],
}
#[derive(Clone, Copy)]
pub struct DescriptorBinding {
    pub binding: u32,
    pub kind: vk::DescriptorType,
    pub count: u32,
    pub stages: vk::ShaderStageFlags,
}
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
pub struct ColorState {
    pub format: vk::Format,
    pub blend: vk::PipelineColorBlendAttachmentState,
}
pub struct GraphicsPipeline<'a> {
    pub sample_mask: u32,
    pub alpha_to_coverage: bool,
    pub negative_one_to_one: bool,
    pub stages: &'a [ShaderStage<'a>],
    pub bindings: &'a [DescriptorBinding],
    pub vertex_bindings: &'a [vk::VertexInputBindingDescription],
    pub vertex_attributes: &'a [vk::VertexInputAttributeDescription],
    pub topology: vk::PrimitiveTopology,
    pub primitive_restart: bool,
    pub raster: RasterState,
    pub depth: DepthState,
    pub colors: &'a [ColorState],
    pub depth_format: vk::Format,
    pub stencil_format: vk::Format,
    pub logic_op: Option<vk::LogicOp>,
    pub blend_constants: [f32; 4],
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
pub struct TextureView {
    pub format: vk::Format,
    pub kind: vk::ImageViewType,
    pub aspect: vk::ImageAspectFlags,
    pub base_level: u32,
    pub levels: u32,
    pub base_layer: u32,
    pub layers: u32,
    pub components: vk::ComponentMapping,
    pub usage: vk::ImageUsageFlags,
}
/// Tightly packed, already detiled guest texels. Block-compressed bytes stay compressed.
pub struct TextureUpload<'a> {
    pub level: u32,
    pub layer: u32,
    pub offset: vk::Offset3D,
    pub extent: vk::Extent3D,
    pub bytes: &'a [u8],
}
pub struct ImageBinding {
    pub binding: u32,
    pub element: u32,
    pub view: u64,
    pub sampler: Option<u64>,
}
pub struct VertexBuffer {
    pub binding: u32,
    pub buffer: u64,
    pub offset: u64,
    pub size: u64,
}
pub struct IndexBuffer {
    pub buffer: u64,
    pub offset: u64,
    pub size: u64,
    pub kind: vk::IndexType,
}
pub struct ColorTarget {
    pub view: Option<u64>,
    pub clear: Option<[f32; 4]>,
}
pub struct DepthTarget {
    pub view: u64,
    pub clear: Option<(f32, u32)>,
}
pub struct DrawPacket<'a> {
    pub pipeline: u64,
    pub buffers: &'a [BufferBinding],
    pub images: &'a [ImageBinding],
    pub vertices: &'a [VertexBuffer],
    pub index: Option<IndexBuffer>,
    pub colors: &'a [ColorTarget],
    pub depth: Option<DepthTarget>,
    pub area: vk::Rect2D,
    pub viewport: vk::Viewport,
    pub scissor: vk::Rect2D,
    pub count: u32,
    pub instances: u32,
    pub first: u32,
    pub vertex_offset: i32,
    pub first_instance: u32,
    /// One VkDrawIndexedIndirectCommand; counts remain GPU-owned.
    pub indirect: Option<IndirectBuffer>,
}

#[derive(Clone, Copy, Debug)]
pub struct IndirectBuffer {
    pub buffer: u64,
    pub offset: u64,
}

#[derive(Clone, Copy)]
pub enum MeshDispatch {
    Direct([u32; 3]),
    Indirect {
        buffer: u64,
        offset: u64,
        count: u32,
        stride: u32,
    },
    IndirectCount {
        buffer: u64,
        offset: u64,
        count_buffer: u64,
        count_offset: u64,
        max_count: u32,
        stride: u32,
    },
}
pub struct MeshPacket<'a> {
    pub graphics: DrawPacket<'a>,
    pub dispatch: MeshDispatch,
}
