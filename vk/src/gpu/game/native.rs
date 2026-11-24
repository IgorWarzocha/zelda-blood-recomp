//! Direct compiler ABI: resident physical resources and per-stage root addresses.
use super::{BufferBinding, ComputeCaps, GameRenderer, graphics};
use crate::Error;
use ash::vk;

mod accesses;
mod address;
mod compute;
mod mesh_arguments;
mod preparation;
mod specialization;
pub use preparation::{
    NativeComputeJob, NativeComputePreparationSession, NativePreparationPermit,
    NativePreparationProgress,
};
pub use specialization::NativeStageSpecialization;
pub(in crate::gpu::game) use specialization::StageSpecialization;

/// Canonical Vulkan order: vertex, tess-control, tess-eval, geometry,
/// fragment, compute, task, mesh. This is not the NVN binding-stage order.
pub type NativeRoots = [u64; 8];
pub const NATIVE_ROOT_BYTES: u32 = 64;
pub(super) const NATIVE_HEAP_BASE: u32 = 64;
pub(super) const NATIVE_HEAP_END: u64 = 128;

/// BDA use declarations carry ownership and dependencies, not descriptors.
#[derive(Clone, Copy, Debug)]
pub struct NativeBufferUse {
    pub buffer: u64,
    pub offset: u64,
    pub size: u64,
    pub write: bool,
    pub stages: vk::ShaderStageFlags,
}

#[derive(Clone, Debug, Default)]
pub struct NativePipelineOptions {
    /// Only request this for stages which the actual device can pin to 32.
    /// Other stages need explicit compiler subwarp semantics.
    pub subgroup32: vk::ShaderStageFlags,
    /// Zero without tessellation; otherwise the native input patch size.
    pub patch_control_points: u32,
    /// Zero or one selects single sampling; otherwise an actual Vulkan sample count.
    pub rasterization_samples: u32,
    pub specialization: std::sync::Arc<[NativeStageSpecialization]>,
    /// Creation policy only, not executable identity. Never compile on a miss.
    pub cache_only: bool,
}

/// Borrowed immutable recipes; the preparation call joins all workers before
/// returning, while installed Vulkan objects remain owned by the renderer.
pub struct NativeComputePreparation<'a> {
    pub id: u64,
    pub spirv: &'a [u32],
    pub bindings: &'a [graphics::DescriptorBinding],
    pub options: NativePipelineOptions,
}

#[derive(Clone, Copy, Debug)]
pub struct NativeCapabilities {
    pub dynamic_texture_offsets: bool,
    pub sampler_mirror_clamp_to_edge: bool,
    pub buffer_device_address: bool,
    pub descriptor_heap: bool,
    pub runtime_descriptor_array: bool,
    pub shader_stages: vk::ShaderStageFlags,
    pub subgroup32_stages: vk::ShaderStageFlags,
    pub subgroup_size: u32,
    pub subgroup_stages: vk::ShaderStageFlags,
    pub subgroup_operations: vk::SubgroupFeatureFlags,
    pub storage_image_read_without_format: bool,
    pub storage_image_write_without_format: bool,
    pub storage_image_extended_formats: bool,
    pub shader_float16: bool,
    pub preserved_float16: bool,
    pub shader_fma: shader::native::FmaFeatures,
    pub denorm_flush_32: bool,
    pub shader_int8: bool,
    pub shader_int16: bool,
    pub storage_buffer8: bool,
    pub storage_buffer16: bool,
    pub storage_image_multisample: bool,
    pub sample_rate_shading: bool,
    pub shader_stencil_export: bool,
    pub shader_float64: bool,
    pub buffer_int64_atomics: bool,
    pub shared_int64_atomics: bool,
    pub cooperative_matrix: bool,
    pub max_push_constants: u32,
    pub max_compute_shared_memory: u32,
    /// Bit N means native rate encoding N is supported for single sampling.
    pub fragment_rates: u16,
    pub fragment_rate_samples: [u32; 16],
    pub primitive_fragment_rate: bool,
    pub mesh_primitive_fragment_rate: bool,
    pub rate_image_texel: [u32; 2],
}

pub(super) struct Invocation<'a> {
    pub roots: &'a NativeRoots,
    pub buffers: &'a [NativeBufferUse],
    pub state: Option<&'a graphics::NativeGraphicsState>,
    pub images: Option<&'a graphics::ImageBindings>,
}

pub(super) fn stage_index(stage: vk::ShaderStageFlags) -> Result<usize, Error> {
    if stage.as_raw().count_ones() != 1 || stage.as_raw() > vk::ShaderStageFlags::MESH_EXT.as_raw()
    {
        return Err(Error::Unsupported);
    }
    Ok(stage.as_raw().trailing_zeros() as usize)
}

pub(super) fn sample_count(samples: u32) -> Result<vk::SampleCountFlags, Error> {
    match samples.max(1) {
        n @ (1 | 2 | 4 | 8 | 16 | 32 | 64) => Ok(vk::SampleCountFlags::from_raw(n)),
        _ => Err(Error::Unsupported),
    }
}

pub(super) fn validate_entry(words: &[u32], stage: vk::ShaderStageFlags) -> Result<(), Error> {
    let model = match stage {
        vk::ShaderStageFlags::VERTEX => 0,
        vk::ShaderStageFlags::TESSELLATION_CONTROL => 1,
        vk::ShaderStageFlags::TESSELLATION_EVALUATION => 2,
        vk::ShaderStageFlags::GEOMETRY => 3,
        vk::ShaderStageFlags::FRAGMENT => 4,
        vk::ShaderStageFlags::COMPUTE => 5,
        vk::ShaderStageFlags::TASK_EXT => 5364,
        vk::ShaderStageFlags::MESH_EXT => 5365,
        _ => return Err(Error::Unsupported),
    };
    if words.len() < 5 || words[0] != 0x07230203 {
        return Err(Error::Shader);
    }
    let mut at = 5;
    let mut found = false;
    while at < words.len() {
        let count = (words[at] >> 16) as usize;
        if count == 0 || count > words.len() - at {
            return Err(Error::Shader);
        }
        if words[at] & 0xffff == 15
            && count >= 5
            && words[at + 3] == 0x6e69616d
            && words[at + 4] == 0
        {
            if words[at + 1] != model {
                return Err(Error::Shader);
            }
            found = true;
        }
        at += count;
    }
    if found { Ok(()) } else { Err(Error::Shader) }
}

pub(super) fn validate_hardware(
    words: &[u32],
    stage: vk::ShaderStageFlags,
    options: &NativePipelineOptions,
    logical: &crate::gpu::logical::Logical,
) -> Result<(), Error> {
    let mut fma_types = shader::native::FmaTypes::default();
    let mut at = 5;
    while at < words.len() {
        let count = (words[at] >> 16) as usize;
        if count == 0 || count > words.len() - at {
            return Err(Error::Shader);
        }
        let fma = fma_types
            .instruction(&words[at..at + count])
            .map_err(|_| Error::Shader)?;
        if !logical.shader_fma.contains(fma)
            || (words[at] & 0xffff == 17
                && count == 2
                && words[at + 1] == 6030
                && logical.shader_fma.bits() == 0)
        {
            eprintln!(
                "vk.native_shader: exact FMA requires enabled width-specific VK_KHR_shader_fma features"
            );
            return Err(Error::Unsupported);
        }
        if words[at] & 0xffff == 16
            && count == 4
            && words[at + 3] == 16
            && matches!(words[at + 2], 4459 | 4462)
            && !logical.preserved_float16
        {
            eprintln!(
                "vk.native_shader: preserved F16 execution modes require the enabled independent ALU contract; recompile with preserved_float16 disabled"
            );
            return Err(Error::Unsupported);
        }
        if words[at] & 0xffff == 16
            && count == 4
            && words[at + 2] == 4460
            && words[at + 3] == 32
            && !logical.denorm_flush_32
        {
            eprintln!(
                "vk.native_shader: DenormFlushToZero 32 requires the device's independent 32-bit flush; recompile with denorm_flush_32 disabled"
            );
            return Err(Error::Unsupported);
        }
        if words[at] & 0xffff == 17
            && count == 2
            && words[at + 1] == 4465
            && !logical.denorm_flush_32
        {
            eprintln!(
                "vk.native_shader: DenormFlushToZero requires shaderDenormFlushToZeroFloat32; recompile with denorm_flush_32 disabled"
            );
            return Err(Error::Unsupported);
        }
        if words[at] & 0xffff == 17
            && count == 2
            && matches!(words[at + 1], 5345 | 5346)
            && !logical.vulkan_memory_model
        {
            eprintln!("vk.native_shader: Vulkan memory model with device scope is not enabled");
            return Err(Error::Unsupported);
        }
        if words[at] & 0xffff == 17 && count == 2 && words[at + 1] == 6022 {
            // The enabled matrix configuration is the qualified compute F16
            // wave32 tile, not blanket support for arbitrary stages/shapes.
            if !logical.cooperative_matrix
                || stage != vk::ShaderStageFlags::COMPUTE
                || !options.subgroup32.contains(stage)
            {
                eprintln!(
                    "vk.native_shader: CooperativeMatrixKHR requires qualified compute wave32 hardware; recompile with cooperative_matrix disabled"
                );
                return Err(Error::Unsupported);
            }
        }
        at += count;
    }
    Ok(())
}

impl GameRenderer {
    pub fn vertex_pipeline_stores_and_atomics_supported(&self) -> bool {
        // Device creation enables the complete supported core feature set.
        self.logical
            .core_features
            .vertex_pipeline_stores_and_atomics
            == vk::TRUE
    }

    pub fn fragment_stores_and_atomics_supported(&self) -> bool {
        self.logical.core_features.fragment_stores_and_atomics == vk::TRUE
    }

    pub fn native_compute_group_limits(&self) -> [u32; 3] {
        self.adapter.limits.max_compute_work_group_count
    }

    pub fn native_capabilities(&self) -> NativeCapabilities {
        NativeCapabilities {
            dynamic_texture_offsets: self.logical.dynamic_texture_offsets,
            sampler_mirror_clamp_to_edge: self.logical.sampler_mirror_clamp_to_edge,
            buffer_device_address: self.logical.buffer_device_address,
            descriptor_heap: self
                .logical
                .native_graphics
                .as_ref()
                .is_some_and(|n| n.heap.properties.max_push_data >= NATIVE_HEAP_END),
            runtime_descriptor_array: self.logical.native_bindless,
            shader_stages: self.logical.native_shader_stages,
            subgroup32_stages: self.logical.native_subgroup32_stages,
            subgroup_size: self.logical.native_subgroup_size,
            subgroup_stages: self.logical.native_subgroup_stages,
            subgroup_operations: self.logical.native_subgroup_operations,
            storage_image_read_without_format: self
                .logical
                .core_features
                .shader_storage_image_read_without_format
                != 0,
            storage_image_write_without_format: self
                .logical
                .core_features
                .shader_storage_image_write_without_format
                != 0,
            storage_image_extended_formats: self
                .logical
                .core_features
                .shader_storage_image_extended_formats
                != 0,
            shader_float16: self.logical.shader_float16,
            preserved_float16: self.logical.preserved_float16,
            shader_fma: self.logical.shader_fma,
            denorm_flush_32: self.logical.denorm_flush_32,
            shader_int8: self.logical.shader_int8,
            shader_int16: self.logical.core_features.shader_int16 != 0,
            storage_buffer8: self.logical.storage_buffer8,
            storage_buffer16: self.logical.storage_buffer16,
            storage_image_multisample: self.logical.core_features.shader_storage_image_multisample
                != 0,
            sample_rate_shading: self.logical.core_features.sample_rate_shading != 0,
            shader_stencil_export: self.logical.shader_stencil_export,
            shader_float64: self.logical.core_features.shader_float64 != 0,
            buffer_int64_atomics: self.logical.buffer_int64_atomics,
            shared_int64_atomics: self.logical.shared_int64_atomics,
            cooperative_matrix: self.logical.cooperative_matrix,
            max_push_constants: self.adapter.limits.max_push_constants_size,
            max_compute_shared_memory: self.adapter.limits.max_compute_shared_memory_size,
            fragment_rates: self.logical.shading_rate.as_ref().map_or(0, |c| {
                c.rates.iter().fold(0, |mask, r| {
                    let encoded = (r.width.trailing_zeros() << 2) | r.height.trailing_zeros();
                    if encoded < 16 {
                        mask | (1 << encoded)
                    } else {
                        mask
                    }
                })
            }),
            fragment_rate_samples: self.logical.shading_rate.as_ref().map_or([0; 16], |c| {
                let mut counts = [0; 16];
                for (rate, samples) in &c.rate_samples {
                    let encoded = (rate.width.trailing_zeros() << 2) | rate.height.trailing_zeros();
                    if encoded < 16 {
                        counts[encoded as usize] = samples.as_raw();
                    }
                }
                counts
            }),
            primitive_fragment_rate: self
                .logical
                .shading_rate
                .as_ref()
                .is_some_and(|c| c.primitive),
            mesh_primitive_fragment_rate: self.logical.primitive_rate_mesh,
            rate_image_texel: self
                .logical
                .shading_rate
                .as_ref()
                .map_or([0, 0], |c| [c.texel.width, c.texel.height]),
        }
    }

    pub fn install_native_graphics(
        &mut self,
        id: u64,
        spec: &graphics::GraphicsPipeline<'_>,
        options: NativePipelineOptions,
    ) -> Result<(), Error> {
        self.install_graphics_native_inner(id, spec, options)
    }

    pub fn install_native_compute(
        &mut self,
        id: u64,
        words: &[u32],
        bindings: &[graphics::DescriptorBinding],
        options: NativePipelineOptions,
    ) -> Result<(), Error> {
        self.install_direct_compute(id, words, bindings, options)
    }

    /// All bytes behind BDA pointers must be declared, including state, cbuf,
    /// span-map, image-map and fault buffers. No guest-address arena is copied.
    pub fn dispatch_native_resources(
        &mut self,
        id: u64,
        groups: [u32; 3],
        indirect: Option<graphics::IndirectBuffer>,
        roots: &NativeRoots,
        uses: &[NativeBufferUse],
        descriptors: &[BufferBinding],
        images: &[graphics::ImageBinding],
    ) -> Result<(), Error> {
        self.dispatch_direct_compute(id, groups, indirect, roots, uses, descriptors, images)
    }

    pub fn draw_native(
        &mut self,
        packet: &graphics::DrawPacket<'_>,
        roots: &NativeRoots,
        uses: &[NativeBufferUse],
        state: Option<&graphics::NativeGraphicsState>,
        images: Option<&graphics::ImageBindings>,
    ) -> Result<(), Error> {
        self.draw_packet(
            packet,
            None,
            Some(Invocation {
                roots,
                buffers: uses,
                state,
                images,
            }),
        )
    }

    pub fn draw_mesh_native(
        &mut self,
        packet: &graphics::MeshPacket<'_>,
        roots: &NativeRoots,
        uses: &[NativeBufferUse],
        state: Option<&graphics::NativeGraphicsState>,
        images: Option<&graphics::ImageBindings>,
    ) -> Result<(), Error> {
        let dispatch = self.validate_mesh(packet.graphics.pipeline, packet.dispatch)?;
        if matches!(dispatch, graphics::MeshDispatch::Direct(groups) if groups.contains(&0))
            || matches!(dispatch, graphics::MeshDispatch::Indirect { count: 0, .. })
        {
            return Ok(());
        }
        self.draw_packet(
            &packet.graphics,
            Some(dispatch),
            Some(Invocation {
                roots,
                buffers: uses,
                state,
                images,
            }),
        )
    }

    pub(super) fn push_native_roots(
        &self,
        command: vk::CommandBuffer,
        layout: vk::PipelineLayout,
        stages: vk::ShaderStageFlags,
        roots: &NativeRoots,
        heap: bool,
    ) -> Result<(), Error> {
        let mut bytes = [0u8; NATIVE_ROOT_BYTES as usize];
        for (slot, address) in bytes.chunks_exact_mut(8).zip(roots) {
            slot.copy_from_slice(&address.to_ne_bytes());
        }
        if heap {
            let native = self
                .logical
                .native_graphics
                .as_ref()
                .ok_or(Error::Unsupported)?;
            unsafe {
                native.heap.push_data(command, 0, &bytes);
            }
        } else {
            unsafe {
                self.logical
                    .device
                    .cmd_push_constants(command, layout, stages, 0, &bytes);
            }
        }
        Ok(())
    }
}

impl GameRenderer {
    pub fn compute_caps(&self) -> ComputeCaps {
        let limits = self.adapter.limits;
        let features = self.logical.core_features;
        ComputeCaps {
            float64: features.shader_float64 != 0,
            storage_alignment: limits.min_storage_buffer_offset_alignment as u32,
            subgroup_size: self.logical.native_subgroup_size,
            gather_bits: limits.sub_texel_precision_bits,
            matrix_max_shared_memory: if self.logical.cooperative_matrix {
                limits.max_compute_shared_memory_size
            } else {
                0
            },
        }
    }
}
