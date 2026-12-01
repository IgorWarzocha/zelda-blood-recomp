//! Runtime heap arrays separate executable typing from live directory occupancy.
use super::*;
use crate::interface::Specialization;

/// Compiler-only cardinality for an enabled sampled runtime array. Retained
/// requests keep their actual count; this cannot be a guest descriptor count.
pub const RUNTIME_SAMPLED_COUNT: u32 = u32::MAX;

/// The independent sampler field in a native guest handle has twelve bits.
pub const MAX_RUNTIME_SAMPLER_COUNT: u32 = 1 << 12;

/// One 16-byte header per binding, in binding order, before the ordinary map.
/// Bounds are record indices in that same immutable allocation. The root's
/// image_count includes headers and entries; every header repeats that total.
#[derive(Clone, Copy, Debug)]
pub struct ImageMapGroup {
    pub binding: u32,
    pub first: u32,
    pub end: u32,
    pub total: u32,
}

impl ImageMapGroup {
    pub fn words(self) -> [u32; 4] {
        [self.binding, self.first, self.end, self.total]
    }
}

/// Resident direct-indexed/compact directory ABI (v3): one prefix record
/// followed by one 16-byte group header per binding, in ascending binding order.
/// The root count covers these header records only (`groups + 1`).
///
/// Each group header carries `[base_handle, table_len, addr_lo, addr_hi]`.
/// The top two bits of `table_len` (`MODE_MASK`) select the lookup mode:
/// - `MODE_DIRECT (0x0000_0000)`:
///   - `table_len == 0` marks an empty group (returns absent `u32::MAX`).
///   - Otherwise, for `offset = handle.wrapping_sub(base_handle)`:
///     if `offset < table_len`, reads `address + offset * (4 or 8)`:
///     - Image group: 4-byte `element: u32` (`u32::MAX` = absent).
///     - Sampler group: 8-byte `[element: u32, sampler_policy: u32]`.
/// - `MODE_SINGLETON (0x4000_0000)`:
///   - Zero memory loads and zero table allocation: if `handle == base_handle`,
///     returns `element = addr_lo`, `sampler_policy = addr_hi`; else `u32::MAX`.
/// - `MODE_COMPACT (0x8000_0000)`:
///   - Sorted compact array of `count = table_len & LEN_MASK` entries at
///     `address` (element index is the array position `0..count`):
///     - Image group: 4-byte `guest_handle: u32`.
///     - Sampler group: 8-byte `[guest_handle: u32, sampler_policy: u32]`.
///
/// A valid legacy flat header has `first >= groups > 0`, so the zero second
/// prefix word makes segmented and flat layouts disjoint for any binding.
#[derive(Clone, Copy, Debug)]
pub struct ImageMapSlice {
    pub base_handle: u32,
    pub table_len: u32,
    pub address: u64,
}
impl ImageMapSlice {
    pub const MAGIC: u32 = 0x524f_5753;
    pub const VERSION: u32 = 3;
    pub const MODE_MASK: u32 = 0xc000_0000;
    pub const LEN_MASK: u32 = 0x3fff_ffff;
    pub const MODE_DIRECT: u32 = 0x0000_0000;
    pub const MODE_SINGLETON: u32 = 0x4000_0000;
    pub const MODE_COMPACT: u32 = 0x8000_0000;
    pub fn prefix(groups: u32) -> [u32; 4] {
        [Self::MAGIC, 0, Self::VERSION, groups]
    }
    pub fn words(self) -> [u32; 4] {
        [
            self.base_handle,
            self.table_len,
            self.address as u32,
            (self.address >> 32) as u32,
        ]
    }
}

impl ImageBinding {
    pub fn runtime_array(&self, enabled: bool) -> bool {
        enabled
            && self.kind == ImageKind::Sampled
            && self.shape != ImageShape::Buffer
            && self.count >= 1
    }

    fn same_executable(&self, other: &Self, runtime: bool) -> bool {
        let Self {
            binding,
            count,
            kind,
            shape,
            component,
            arrayed,
            multisampled,
            depth,
            format,
            access,
            instructions,
            texel_swizzle,
        } = self;
        (*count == other.count || (self.runtime_array(runtime) && other.runtime_array(runtime)))
            && *binding == other.binding
            && *kind == other.kind
            && *shape == other.shape
            && *component == other.component
            && *arrayed == other.arrayed
            && *multisampled == other.multisampled
            && *depth == other.depth
            && *format == other.format
            && *access == other.access
            && *instructions == other.instructions
            && *texel_swizzle == other.texel_swizzle
    }
}

impl SamplerBinding {
    /// Requires the actual header-based image-directory route, not only the
    /// device flag. Hardware wrapping remains on the live sampler objects.
    pub fn runtime_array(&self, directory: bool) -> bool {
        directory
            && (1..=MAX_RUNTIME_SAMPLER_COUNT).contains(&self.count)
            && self.binding % super::super::IMAGE_BINDING_STRIDE == 255
            && self.address_modes.len() == self.count as usize
            && self
                .address_modes
                .iter()
                .flatten()
                .all(|&mode| matches!(mode, 1 | 3 | 5 | 6 | 7))
    }

    fn same_executable(&self, other: &Self, directory: bool) -> bool {
        self == other
            || (self.binding == other.binding
                && self.runtime_array(directory)
                && other.runtime_array(directory))
    }
}

impl Specialization {
    pub fn runtime_image_directory(&self) -> bool {
        self.images
            .iter()
            .any(|image| image.runtime_array(self.runtime_sampled_images))
    }

    /// Exact code equivalence for this explicit ABI only. Resource membership,
    /// live counts, mapping generations and faults are never proven by it.
    pub fn same_executable(&self, other: &Self) -> bool {
        let directory = self.runtime_image_directory() && other.runtime_image_directory();
        let Self {
            fault_capture,
            cooperative_matrix,
            vulkan_memory_model,
            preserved_float16,
            shader_fma,
            denorm_flush_32,
            dynamic_texture_offsets,
            runtime_sampled_images,
            readonly_constant_banks,
            qualified_constant_domain,
            images,
            samplers,
            inputs,
            fragment_outputs,
            subgroup_size,
            geometry_input,
            patch_vertices,
            tess_eval,
        } = self;
        *fault_capture == other.fault_capture
            && *cooperative_matrix == other.cooperative_matrix
            && *vulkan_memory_model == other.vulkan_memory_model
            && *preserved_float16 == other.preserved_float16
            && *shader_fma == other.shader_fma
            && *denorm_flush_32 == other.denorm_flush_32
            && *dynamic_texture_offsets == other.dynamic_texture_offsets
            && *runtime_sampled_images == other.runtime_sampled_images
            && *readonly_constant_banks == other.readonly_constant_banks
            && *qualified_constant_domain == other.qualified_constant_domain
            && images.len() == other.images.len()
            && images
                .iter()
                .zip(&other.images)
                .all(|(a, b)| a.same_executable(b, *runtime_sampled_images))
            && samplers.len() == other.samplers.len()
            && samplers
                .iter()
                .zip(&other.samplers)
                .all(|(a, b)| a.same_executable(b, directory))
            && *inputs == other.inputs
            && *fragment_outputs == other.fragment_outputs
            && *subgroup_size == other.subgroup_size
            && *geometry_input == other.geometry_input
            && *patch_vertices == other.patch_vertices
            && *tess_eval == other.tess_eval
    }
}
