use super::super::BufferBinding;
use ash::vk;

pub struct ShaderStage<'a> {
    pub stage: vk::ShaderStageFlags,
    pub spirv: &'a [u32],
}
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct DescriptorBinding {
    pub binding: u32,
    pub kind: vk::DescriptorType,
    /// Zero selects a sampled runtime array only on the enabled native heap
    /// route. Live supplied elements must form a complete checked array.
    pub count: u32,
    pub stages: vk::ShaderStageFlags,
}

/// Resource-independent compute compilation. Borrowed code stays alive until
/// the bounded native preparation batch has joined all compiler workers.
pub struct ComputePipelinePreparation<'a> {
    pub id: u64,
    pub spirv: &'a [u32],
    pub bindings: Vec<DescriptorBinding>,
    pub cooperative_matrix: bool,
    pub local_size: [u32; 3],
}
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

/// Current guest state recorded explicitly for each native draw, including PSO hits.
#[derive(Clone, Copy, Debug)]
pub struct NativeGraphicsState {
    pub raster: RasterState,
    pub depth: DepthState,
    pub sample_mask: u32,
    pub alpha_to_coverage: bool,
    pub negative_one_to_one: bool,
    pub blend_constants: [f32; 4],
    pub output: Option<super::NativeOutputState>,
}

#[derive(Clone, Copy)]
pub struct ColorState {
    pub format: vk::Format,
    pub blend: vk::PipelineColorBlendAttachmentState,
}
pub struct GraphicsPipeline<'a> {
    /// Guest graphics may use layout-independent native shader parts. Host UI
    /// owns its private descriptor sets and deliberately keeps the legacy ABI.
    pub native_shader_parts: bool,
    pub shading_rate: ShadingRateState,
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

pub struct PreparationShaderStage {
    pub stage: vk::ShaderStageFlags,
    pub spirv: super::ShaderWords,
}

/// Native graphics shader subset, not an executable pipeline. Descriptor
/// counts are deliberately not baked into its descriptor-heap resource map.
pub struct GraphicsShaderPreparation {
    pub part: GraphicsShaderPart,
    pub stages: Vec<PreparationShaderStage>,
    pub bindings: Vec<ShaderResourceBinding>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum GraphicsShaderPart {
    PreRaster,
    Fragment,
}

/// A shader binding map has no runtime array cardinality. Do not turn this
/// into a complete-pipeline DescriptorBinding with a fabricated count.
pub struct ShaderResourceBinding {
    pub binding: u32,
    pub kind: vk::DescriptorType,
    pub stages: vk::ShaderStageFlags,
}

/// An owned native graphics compilation recipe. All code, layout declarations
/// and render state remain alive through the joined preparation batch.
pub struct GraphicsPipelinePreparation {
    pub id: u64,
    pub native_shader_parts: bool,
    pub shading_rate: ShadingRateState,
    pub sample_mask: u32,
    pub alpha_to_coverage: bool,
    pub negative_one_to_one: bool,
    pub stages: Vec<PreparationShaderStage>,
    pub bindings: Vec<DescriptorBinding>,
    pub vertex_bindings: Vec<vk::VertexInputBindingDescription>,
    pub vertex_attributes: Vec<vk::VertexInputAttributeDescription>,
    pub topology: vk::PrimitiveTopology,
    pub primitive_restart: bool,
    pub raster: RasterState,
    pub depth: DepthState,
    pub colors: Vec<ColorState>,
    pub depth_format: vk::Format,
    pub stencil_format: vk::Format,
    pub logic_op: Option<vk::LogicOp>,
    pub blend_constants: [f32; 4],
}

impl GraphicsPipelinePreparation {
    pub fn with_spec<T>(&self, compile: impl FnOnce(&GraphicsPipeline<'_>) -> T) -> T {
        let stages: Vec<_> = self
            .stages
            .iter()
            .map(|s| ShaderStage {
                stage: s.stage,
                spirv: &s.spirv,
            })
            .collect();
        compile(&GraphicsPipeline {
            native_shader_parts: self.native_shader_parts,
            shading_rate: self.shading_rate,
            sample_mask: self.sample_mask,
            alpha_to_coverage: self.alpha_to_coverage,
            negative_one_to_one: self.negative_one_to_one,
            stages: &stages,
            bindings: &self.bindings,
            vertex_bindings: &self.vertex_bindings,
            vertex_attributes: &self.vertex_attributes,
            topology: self.topology,
            primitive_restart: self.primitive_restart,
            raster: self.raster,
            depth: self.depth,
            colors: &self.colors,
            depth_format: self.depth_format,
            stencil_format: self.stencil_format,
            logic_op: self.logic_op,
            blend_constants: self.blend_constants,
        })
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
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ImageBinding {
    pub binding: u32,
    pub element: u32,
    /// None is an explicit native null image, not a missing registered ID.
    pub view: Option<u64>,
    pub sampler: Option<u64>,
    /// Source-proven permission for this entry. None conservatively treats
    /// storage descriptors as writers. Callers must union every admitting use,
    /// including opaque candidates and unresolved texel-buffer global access.
    pub storage_write: Option<bool>,
}
impl ImageBinding {
    pub(in crate::gpu::game) fn writes_storage(&self, kind: vk::DescriptorType) -> bool {
        matches!(
            kind,
            vk::DescriptorType::STORAGE_IMAGE | vk::DescriptorType::STORAGE_TEXEL_BUFFER
        ) && self.storage_write.unwrap_or(true)
    }
}
pub struct VertexBuffer {
    pub binding: u32,
    pub buffer: u64,
    pub offset: u64,
    pub size: u64,
}
#[derive(Clone, Copy)]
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
#[derive(Clone, Copy)]
pub struct DepthTarget {
    pub view: u64,
    pub clear: Option<(f32, u32)>,
}
#[derive(Clone, Copy)]
pub struct DrawPacket<'a> {
    pub shading_rate: Option<ShadingRateImage>,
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

/// Exact native factorization of shader-selected NVN shading-rate palettes.
#[derive(Clone, Copy, Debug)]
pub struct ShadingRateState {
    /// Compiler specialization IDs 0x56520000 through 0x5652000f.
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

/// R8_UINT NVN indices and converted palette entries for the GPU lookup.
#[derive(Clone, Copy)]
pub struct ShadingRateImage {
    pub view: u64,
    pub rates: [u32; 16],
    pub flip_y: bool,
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
