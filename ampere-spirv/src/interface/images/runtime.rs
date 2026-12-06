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

/// Resident direct-indexed/compact directory ABI (v4): one prefix record
/// followed by one 16-byte group header per binding, in ascending binding order.
/// The root count covers these header records only (`groups + 1`).
///
/// Each group header carries `[base_handle, table_len, addr_lo, addr_hi]`.
/// - Sampler groups (12-bit guest handle `0..=4095`) always use `MODE_DIRECT`
///   (`table_len == 0` for empty, otherwise `offset = handle.wrapping_sub(base_handle)`
///   and `address + offset * 8` holding `[element: u32, sampler_policy: u32]`).
/// - Image groups use the top bit of `table_len` (`MODE_COMPACT`) to select:
///   - `MODE_DIRECT (0x0000_0000)`:
///     - `table_len == 0` marks an empty group (returns absent `u32::MAX`).
///     - Otherwise `address + offset * 4` holds `element: u32` (`u32::MAX` = absent).
///   - `MODE_COMPACT (0x8000_0000)`:
///     - Sorted compact array of `count = table_len & LEN_MASK` 4-byte
///       `guest_handle: u32` entries at `address` (element index is `0..count`).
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
    pub const VERSION: u32 = 4;
    pub const MODE_MASK: u32 = 0x8000_0000;
    pub const LEN_MASK: u32 = 0x7fff_ffff;
    pub const MODE_DIRECT: u32 = 0x0000_0000;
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
            fault_reporting,
            cooperative_matrix,
            vulkan_memory_model,
            preserved_float16,
            shader_fma,
            denorm_flush_32,
            dynamic_texture_offsets,
            runtime_sampled_images,
            readonly_constant_banks,
            qualified_constant_banks,
            images,
            samplers,
            inputs,
            alpha_test,
            fragment_outputs,
            subgroup_size,
            geometry_input,
            patch_vertices,
            tess_eval,
        } = self;
        *fault_capture == other.fault_capture
            && *fault_reporting == other.fault_reporting
            && *cooperative_matrix == other.cooperative_matrix
            && *vulkan_memory_model == other.vulkan_memory_model
            && *preserved_float16 == other.preserved_float16
            && *shader_fma == other.shader_fma
            && *denorm_flush_32 == other.denorm_flush_32
            && *dynamic_texture_offsets == other.dynamic_texture_offsets
            && *runtime_sampled_images == other.runtime_sampled_images
            && *readonly_constant_banks == other.readonly_constant_banks
            && *qualified_constant_banks == other.qualified_constant_banks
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
            && *alpha_test == other.alpha_test
            && *fragment_outputs == other.fragment_outputs
            && *subgroup_size == other.subgroup_size
            && *geometry_input == other.geometry_input
            && *patch_vertices == other.patch_vertices
            && *tess_eval == other.tess_eval
    }
}
