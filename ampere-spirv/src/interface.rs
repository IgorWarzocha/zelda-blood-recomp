//! Native compiler/runtime contract. Guest addresses never name host storage.
//!
//! The root table and every address it names remain alive through physical
//! completion. Buffer access metadata is required even for descriptorless BDA
//! loads: an address is not a replacement for ownership or a queue dependency.
//! C1 is the immutable original source slice identified by
//! `ProgramInfo::{constants_offset, constants_bytes}`. Its live binding must name
//! those exact bytes; mutable guest constant banks never replace that source
//! owner. Executed C1 loads still retain their ordinary bounds and fault checks.

use crate::program::Stage;

pub const ABI_VERSION: u32 = 5;
pub const TIC_MASK: u32 = (1 << 20) - 1;
pub const TSC_SHIFT: u32 = 20;
pub const PTE_VALID: u64 = 0x1;
pub const PTE_LARGE_16M: u64 = 0x2;
pub const PTE_READ: u64 = 0x4;
pub const PTE_WRITE: u64 = 0x8;
pub const STAGE_COUNT: usize = 8;
/// A graphics launch never binds a compute stage. Rate-writing graphics
/// shaders read this lane as 16 packed KHR rate nibbles, not a root address.
pub const RATE_PALETTE_SLOT: usize = Stage::Compute.native_index();
pub const ROOT_PUSH_BYTES: u32 = 64;
pub const IMAGE_BINDING_STRIDE: u32 = 256;
pub const CBUF_COUNT: usize = 18;
/// Private input bytes cannot alias guest writes and remain immutable through
/// this shader invocation. Access permissions alone never establish this fact.
pub const CBUF_IMMUTABLE: u32 = 1 << 31;
pub const ROOT_CBUF_WORD: u32 = 4;
pub const ROOT_MEMORY_WORD: u32 = ROOT_CBUF_WORD + CBUF_COUNT as u32 * 4;
pub const ROOT_IMAGES_WORD: u32 = ROOT_MEMORY_WORD + 2;
pub const ROOT_FAULT_WORD: u32 = ROOT_IMAGES_WORD + 2;
pub const ROOT_HINTS_WORD: u32 = 84;
pub const ROOT_HINT_COUNT_WORD: u32 = 86;
/// Optional pointer to source-ordered 16-byte TXQ rows: [TIC, X, Y, Z].
/// The unreachable TIC u32::MAX marks an unbound row.
pub const ROOT_QUERY_WORD: u32 = 88;
/// Heap index of the bound texture pool's slot 0, and that pool's capacity.
/// Sampled views live at `base + tic`. Array views live at `base + count + tic`.
/// Storage views live at `base + 2 * count + tic`.
pub const ROOT_IMAGE_POOL_WORD: u32 = 90;
pub const ROOT_IMAGE_POOL_COUNT_WORD: u32 = 91;
/// `sampler_pool_base + 2 * tsc + {0 float, 1 int}`.
pub const ROOT_SAMPLER_POOL_WORD: u32 = 92;
/// Guest sampler-pool capacity. `tsc_policy[tsc]` is in range only for `tsc < count`.
pub const ROOT_SAMPLER_POOL_COUNT_WORD: u32 = 93;
/// 16-byte `tic_meta[tic]`: tag, width, height, depth_or_layers.
/// Bit 0 of tag is valid. Bits 1..3 are shape (D1=0, D2=1, D3=2, Cube=3).
/// Bits 8..15 are the scalar tag. Bits 16..27 are the 4×3 texel swizzle.
/// Bits 28..31 are mip levels.
pub const ROOT_TIC_META_WORD: u32 = 94;
/// 4-byte `tsc_policy[tsc]`, NVN wrap modes from `SamplerBinding::encode_policy`.
pub const ROOT_TSC_POLICY_WORD: u32 = 96;
pub const ROOT_WORDS: usize = 98;
/// Optional per-stage queue-state specialization. Defaults retain live root
/// metadata; addresses, guest contents and executed verdicts never specialize.
pub const STATE_SPECIALIZATION_ENABLE: u32 = 0x5354_0000;
pub const STATE_SPECIALIZATION_BASE: u32 = 0x5354_0100;
pub const STATE_SPECIALIZATION_WORDS: [u32; CBUF_COUNT + 4] = {
    let mut words = [0; CBUF_COUNT + 4];
    words[0] = 1;
    words[1] = 2;
    words[2] = 3;
    words[3] = ROOT_FAULT_WORD + 2;
    let mut bank = 0;
    while bank < CBUF_COUNT {
        words[bank + 4] = ROOT_CBUF_WORD + bank as u32 * 4 + 2;
        bank += 1;
    }
    words
};
pub const MEMORY_SPAN_WORDS: usize = 8;
pub const ACCESS_READ: u32 = 1;
pub const ACCESS_WRITE: u32 = 2;
pub const ACCESS_CONSTANT: u32 = 4;
pub const ACCESS_IMAGE: u32 = 8;
pub const ACCESS_LOCAL: u32 = 16;
pub const ACCESS_SHARED: u32 = 32;
pub const ACCESS_EXECUTE: u32 = 64;
pub const ACCESS_ATTRIBUTE: u32 = 128;
/// Executed sampler selection requires unavailable wrap/filter lowering.
pub const ACCESS_SAMPLER_WRAP: u32 = 256;
/// Three raw NVN wrap modes occupy three bits each, S then T then R.
pub const SAMPLER_WRAP_SHIFT: u32 = 16;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DriverKind {
    #[default]
    Compute,
    Graphics {
        storage_byte: u32,
    },
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DriverLayout {
    pub kind: DriverKind,
    pub roots: [u8; 8],
    pub uniform_buffers: u8,
    pub storage_buffers: u8,
    pub textures: u8,
    pub images: u8,
}

impl DriverLayout {
    pub fn root_end(self) -> u32 {
        if matches!(self.kind, DriverKind::Graphics { .. }) {
            return 0x210;
        }
        self.roots.iter().fold(16, |at, &words| {
            (at + u32::from(words) * 4).div_ceil(16) * 16
        })
    }

    pub fn storage_start(self) -> u32 {
        if let DriverKind::Graphics { storage_byte } = self.kind {
            return storage_byte;
        }
        self.root_end() + u32::from(self.uniform_buffers) * 16
    }

    pub fn texture_start(self) -> u32 {
        if matches!(self.kind, DriverKind::Graphics { .. }) {
            return 0x20;
        }
        self.storage_start() + u32::from(self.storage_buffers) * 16
    }

    pub fn image_start(self) -> u32 {
        if matches!(self.kind, DriverKind::Graphics { .. }) {
            return 0x120;
        }
        self.texture_start() + u32::from(self.textures) * 8
    }

    pub fn handle_bank(self) -> u8 {
        if matches!(self.kind, DriverKind::Graphics { .. }) {
            2
        } else {
            0
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ProgramInfo {
    pub stage: Stage,
    pub local_size: [u32; 3],
    pub local_bytes: u32,
    pub shared_bytes: u32,
    pub constants_offset: u32,
    pub constants_bytes: u32,
    pub driver: DriverLayout,
    pub fragment_mask: u32,
    pub fragment_depth: bool,
    pub fragment_sample_mask: bool,
    pub output_topology: u32,
    pub max_output_vertices: u32,
    pub invocations: u32,
}

impl Stage {
    /// Vulkan pipeline order, not NVN's binding-stage numbering.
    pub const fn native_index(self) -> usize {
        match self {
            Self::Vertex => 0,
            Self::TessControl => 1,
            Self::TessEval => 2,
            Self::Geometry => 3,
            Self::Fragment => 4,
            Self::Compute => 5,
            Self::Task => 6,
            Self::Mesh => 7,
        }
    }

    pub const fn nvn_index(self) -> usize {
        match self {
            Self::Vertex => 0,
            Self::TessControl => 3,
            Self::TessEval => 4,
            Self::Geometry => 2,
            Self::Fragment => 1,
            Self::Compute => 5,
            Self::Task => 6,
            Self::Mesh => 7,
        }
    }
}

/// One queue-owned native constant-bank view. Size is bytes, not words.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ConstantBank {
    pub address: u64,
    pub bytes: u32,
    pub flags: u32,
}

/// One initialized, coherent native view of an actual guest interval.
/// Sorted non-overlapping guest intervals are searched by the shader. Aliases
/// must already resolve to the correct ordered producer, never a RAM guess.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct MemorySpan {
    pub guest: u64,
    pub physical: u64,
    pub bytes: u64,
    pub access: u32,
}

impl MemorySpan {
    pub fn words(self) -> [u32; MEMORY_SPAN_WORDS] {
        [
            self.guest as u32,
            (self.guest >> 32) as u32,
            self.physical as u32,
            (self.physical >> 32) as u32,
            self.bytes as u32,
            (self.bytes >> 32) as u32,
            self.access,
            0,
        ]
    }
}

/// Header words are [ABI version, memory-span count, image-map count, flags].
/// Next come 18 constant-bank entries, then memory-map/image-map/fault BDAs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RootState {
    pub flags: u32,
    pub constants: [ConstantBank; CBUF_COUNT],
    pub memory_address: u64,
    pub memory_count: u32,
    pub image_address: u64,
    pub image_count: u32,
    pub fault_address: u64,
    pub alpha_reference: u32,
    pub first_mesh_group: u32,
    /// Optional immutable MemorySpan slots in Analysis::global_hint_keys order.
    /// A zero access mask invalidates a slot; zero count disables all hints.
    pub hint_address: u64,
    pub hint_count: u32,
    pub query_address: u64,
    pub image_pool_base: u32,
    pub image_pool_count: u32,
    pub sampler_pool_base: u32,
    pub sampler_pool_count: u32,
    pub tic_meta: u64,
    pub tsc_policy: u64,
}

impl Default for RootState {
    fn default() -> Self {
        Self {
            flags: 0,
            constants: [ConstantBank::default(); CBUF_COUNT],
            memory_address: 0,
            memory_count: 0,
            image_address: 0,
            image_count: 0,
            fault_address: 0,
            alpha_reference: 0,
            first_mesh_group: 0,
            hint_address: 0,
            hint_count: 0,
            query_address: 0,
            image_pool_base: 0,
            image_pool_count: 0,
            sampler_pool_base: 0,
            sampler_pool_count: 0,
            tic_meta: 0,
            tsc_policy: 0,
        }
    }
}

impl RootState {
    pub fn words(&self) -> [u32; ROOT_WORDS] {
        let mut words = [0; ROOT_WORDS];
        words[..4].copy_from_slice(&[ABI_VERSION, self.memory_count, self.image_count, self.flags]);
        for (index, bank) in self.constants.iter().enumerate() {
            let at = ROOT_CBUF_WORD as usize + index * 4;
            words[at..at + 4].copy_from_slice(&[
                bank.address as u32,
                (bank.address >> 32) as u32,
                bank.bytes,
                bank.flags,
            ]);
        }
        for (offset, address) in [
            (ROOT_MEMORY_WORD, self.memory_address),
            (ROOT_IMAGES_WORD, self.image_address),
            (ROOT_FAULT_WORD, self.fault_address),
            (ROOT_HINTS_WORD, self.hint_address),
            (ROOT_QUERY_WORD, self.query_address),
            (ROOT_TIC_META_WORD, self.tic_meta),
            (ROOT_TSC_POLICY_WORD, self.tsc_policy),
        ] {
            words[offset as usize] = address as u32;
            words[offset as usize + 1] = (address >> 32) as u32;
        }
        words[82] = self.alpha_reference;
        words[83] = self.first_mesh_group;
        words[ROOT_HINT_COUNT_WORD as usize] = self.hint_count;
        words[ROOT_IMAGE_POOL_WORD as usize] = self.image_pool_base;
        words[ROOT_IMAGE_POOL_COUNT_WORD as usize] = self.image_pool_count;
        words[ROOT_SAMPLER_POOL_WORD as usize] = self.sampler_pool_base;
        words[ROOT_SAMPLER_POOL_COUNT_WORD as usize] = self.sampler_pool_count;
        words
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scalar {
    Float,
    Sint,
    Uint,
}

mod images;
pub use images::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ConstantUse {
    pub bank: u8,
    pub minimum_bytes: u32,
    pub indexed: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Io {
    pub location: u32,
    pub component: u8,
    pub scalar: Scalar,
    pub flat: bool,
    pub per_primitive: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Interface {
    pub control_flow: ControlFlow,
    /// Physical banks still consumed by emitted shader memory operations.
    pub constants: Vec<ConstantUse>,
    /// C0 firstInstance still needs publication, including indirect GPU copies.
    pub first_instance_constant: bool,
    pub images: Vec<ImageBinding>,
    pub samplers: Vec<SamplerBinding>,
    pub image_uses: Vec<ImageUse>,
    pub inputs: Vec<Io>,
    pub outputs: Vec<Io>,
    pub global_access: u32,
    pub local_bytes: u32,
    pub shared_bytes: u32,
    pub required_subgroup: Option<u32>,
    pub writes_shading_rate: bool,
    pub required_features: RequiredFeatures,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ControlFlow {
    #[default]
    Structured,
    BlockDispatch,
    InstructionDispatch,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RequiredFeatures {
    pub cooperative_matrix: bool,
    pub vulkan_memory_model: bool,
    /// Binary16 arithmetic with denorm preservation and round-to-nearest-even.
    pub preserved_float16: bool,
    /// Exact OpFmaKHR widths enabled independently of rounding and denorm modes.
    pub shader_fma: FmaFeatures,
    /// The module declares DenormFlushToZero for 32-bit factors.
    pub denorm_flush_32: bool,
    pub storage8: bool,
    pub storage16: bool,
    pub buffer_int64_atomics: bool,
    pub shared_int64_atomics: bool,
    pub storage_image_read_without_format: bool,
    pub storage_image_write_without_format: bool,
    pub runtime_descriptor_array: bool,
}

/// Width-specific VK_KHR_shader_fma contracts, independent of float modes.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FmaFeatures {
    pub float16: bool,
    pub float32: bool,
}

impl FmaFeatures {
    pub fn contains(self, required: Self) -> bool {
        (!required.float16 || self.float16) && (!required.float32 || self.float32)
    }

    pub fn union(self, other: Self) -> Self {
        Self {
            float16: self.float16 || other.float16,
            float32: self.float32 || other.float32,
        }
    }

    pub fn bits(self) -> u32 {
        u32::from(self.float16) | (u32::from(self.float32) << 1)
    }

    pub fn from_bits(bits: u32) -> Option<Self> {
        (bits & !3 == 0).then_some(Self {
            float16: bits & 1 != 0,
            float32: bits & 2 != 0,
        })
    }
}
mod global;
pub use global::*;
mod offset;
pub use offset::*;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Analysis {
    pub program: ProgramInfo,
    /// Original logical inputs, including CPU resource and pointer selection.
    pub constants: Vec<ConstantUse>,
    /// Source-owned physical requirements after native draw-input lowering.
    pub native_constants: Vec<ConstantUse>,
    /// C1 extent required by the retained qualified source plan, when available.
    pub qualified_constant_bytes: Option<u32>,
    pub first_instance_constant: bool,
    /// Physical may-read mask for compute C0 group words after builtin lowering.
    pub compute_group_reads: u8,
    pub mesh_group_reads: u8, // May-read mask for graphics C0 words at 0x8e0, 0x8e4, 0x8e8, 0x8f0.
    /// Source-owned union of fixed logical reads. None is unconsumed or unknown/indexed.
    pub constant_read_ranges: [Option<std::sync::Arc<[std::ops::Range<u32>]>>; CBUF_COUNT],
    pub images: Vec<ImageUse>,
    /// Dimension queries that read a captured graphics C2 TIC at provable LOD 0.
    /// The index in this source-ordered list names the corresponding runtime row.
    pub metadata_queries: Vec<u32>,
    /// Direct non-MS TLD or shaped-slot TXQ declarations, in source order.
    /// A TXQ entry is a candidate ABI, not a statement about the live view.
    pub sampled_aux_dimensions: Vec<(u32, u8)>,
    /// Complete register producers; runtime still proves current queued inputs,
    /// singleton values and disjointness from this operation's writes.
    pub image_handle_sources: Vec<ImageHandleSource>,
    pub global_access: u32,
    /// Source-proven indexed CB64 pointer-table candidates. Runtime expansion
    /// is bounded by the actual queued bank's logical byte extent, not RAM.
    pub indexed_global_roots: Vec<IndexedGlobalRoot>,
    /// At least one consumer lacks exhaustive source address coverage.
    /// Bound resources remain valid; this is not permission to map RAM.
    pub unresolved_global: bool,
    /// Access classes with unknown alternatives after final CFG convergence.
    /// Runtime expression, authority or allocation-bound failures add fallback.
    pub unresolved_global_access: u32,
    /// Sorted unique NVN SSBO slots (`0..16`) targeted by Direct BDA hints.
    pub ssbo_hint_slots: Vec<u8>,
    /// Global consumers sorted by `instruction` eligible for Direct BDA lowering.
    pub ssbo_direct_targets: Vec<SsboDirectTarget>,
}

impl Analysis {
    pub fn has_typed_images(&self) -> bool {
        self.images.len() != self.metadata_queries.len()
    }

    pub fn needs_sampled_descriptors(&self) -> bool {
        self.images.iter().any(|u| {
            u.kind == ImageKind::Sampled
                && self.metadata_queries.binary_search(&u.instruction).is_err()
        })
    }
}

/// Output primitive emitted for a mesh shader. Absent for every other stage,
/// and for a mesh module that did not declare one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MeshOutput {
    Points,
    Lines,
    Triangles,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Artifact {
    /// Stable digest of actual SPIR-V, ABI and stage, computed once at compile.
    pub fingerprint: [u8; 32],
    pub abi_version: u32,
    pub stage: Stage,
    pub spirv: Vec<u32>,
    pub interface: Interface,
    pub local_size: [u32; 3],
    pub program: ProgramInfo,
    /// Taken from the execution mode written into this module. Pipeline variants
    /// read it here; they do not scan the SPIR-V again.
    pub mesh_output: Option<MeshOutput>,
}

impl Artifact {
    /// Recompute the complete content identity directly from its stored words.
    pub fn content_fingerprint(&self) -> [u8; 32] {
        crate::sha256_parts(self.spirv.iter().map(|word| word.to_le_bytes()).chain([
            self.abi_version.to_le_bytes(),
            (self.stage.native_index() as u32).to_le_bytes(),
        ]))
    }
}

/// Actual host specialization facts, never inferred from a successful emit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GeometryInput {
    Points,
    Lines,
    LinesAdjacency,
    Triangles,
    TrianglesAdjacency,
}

impl GeometryInput {
    pub const fn vertices(self) -> u32 {
        match self {
            Self::Points => 1,
            Self::Lines => 2,
            Self::LinesAdjacency => 4,
            Self::Triangles => 3,
            Self::TrianglesAdjacency => 6,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TessDomain {
    Triangles,
    Quads,
    Isolines,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TessSpacing {
    Equal,
    FractionalEven,
    FractionalOdd,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TessEval {
    pub domain: TessDomain,
    pub spacing: TessSpacing,
    /// Actual Vulkan vertex order after host coordinate/front-face conversion.
    pub clockwise: bool,
    pub point_mode: bool,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Specialization {
    /// Selected real compute/fragment first-fault operands; requires an extended verdict
    /// allocation. This never changes execution guards or resource admission.
    pub fault_capture: bool,
    /// Opt-in first-fault reporting to `ROOT_FAULT_WORD` (for `ZELDA_NVN_FAULT_SOURCES`).
    /// Production shaders default to `false`, keeping all bounds/alignment/permission
    /// guards while omitting `OpAtomicIAdd`/`OpStore` to `ROOT_FAULT_WORD` and fault-latch
    /// variables so RADV sees `writes_memory = false` on non-writing stages.
    pub fault_reporting: bool,
    /// Host-qualified F16 16x16x16 cooperative matrix, complete compute wave32.
    pub cooperative_matrix: bool,
    /// Vulkan memory model with device scope, both enabled on the consumer.
    pub vulkan_memory_model: bool,
    /// Enabled F16 ALU with DenormPreserve16 and RoundingModeRTE16.
    /// Both mode families must be independent of F32; no F64 is emitted.
    /// Independent of cooperative matrices, shader stage and subgroup width.
    pub preserved_float16: bool,
    /// Exact OpFmaKHR widths enabled independently of rounding and denorm modes.
    pub shader_fma: FmaFeatures,
    /// The device flushes 32-bit denormals when a module declares
    /// DenormFlushToZero 32, independently of the other widths.
    pub denorm_flush_32: bool,
    /// Vulkan maintenance8 enabled on the consuming device, not just advertised.
    pub dynamic_texture_offsets: bool,
    /// Enabled runtime descriptor arrays on the consuming native heap route.
    /// Sampled arrays keep exact live counts; their executable uses map headers.
    pub runtime_sampled_images: bool,
    /// Host-qualified read-only constant-bank mask for this consumer.
    /// Bit i selects bank i; zero retains the conservative mutable path.
    /// This does not remove reached guest bounds or fault checks.
    pub readonly_constant_banks: u32,
    /// Host-qualified constant-bank bitmask for this invocation: bit `b` guarantees
    /// a present, 4-byte-aligned descriptor covering native-use extents (and
    /// qualified C1 bytes when `b == 1`). Unset bits retain runtime guards.
    pub qualified_constant_banks: u32,
    pub images: Vec<ImageBinding>,
    pub samplers: Vec<SamplerBinding>,
    pub inputs: Vec<Io>,
    /// Fragment shaders emit NVN alpha-test (`OpKill` against `RootState.flags`
    /// and `alpha_reference`) only when this draw enables alpha testing.
    /// Defaults to `false` so opaque fragment shaders omit `OpKill`, enabling
    /// `EarlyFragmentTests` and GFX12 Hi-Z rejection.
    pub alpha_test: bool,
    pub fragment_outputs: Vec<Scalar>,
    /// Native subgroup width selected by Vulkan. Warp operations preserve
    /// independent groups of 32 lanes when hardware requires width 64.
    pub subgroup_size: u32,
    pub geometry_input: Option<GeometryInput>,
    /// Actual input patch count, not tessellation-control output count.
    pub patch_vertices: u32,
    /// Missing facts are an error for TE; no triangle/equal/CCW defaults.
    pub tess_eval: Option<TessEval>,
}

/// Physical fault words: enabled, misses, first guest address lo/hi, native
/// instruction byte offset, access flags, requested bytes, runtime identity
/// cookie. The compiler preserves word 7; completion validates its immutable
/// per-allocation cookie without a second readback.
pub const FAULT_WORDS: usize = 8;
pub const FAULT_CAPTURE_GPRS: usize = 255;
pub const FAULT_CAPTURE_URS: usize = 63;
/// Optional same-first-fault tail: magic, instruction[4], all architectural
/// GPR/UR words, P[7], UP[7], then six stage-specific words. Compute uses
/// LocalInvocationId[3], WorkgroupId[3]; fragment uses FragCoord[4] (F32 bits),
/// FrontFacing, HelperInvocation (always zero: helpers cannot elect a fault).
/// Distinct magic tags identify these layouts. Zero-register sentinels are
/// implicit. The ordinary eight-word header/cookie is unchanged.
pub const FAULT_CAPTURE_WORDS: usize = 1 + 4 + FAULT_CAPTURE_GPRS + FAULT_CAPTURE_URS + 14 + 6;
pub const FAULT_CAPTURE_MAGIC: u32 = 0x4e565332;
pub const FAULT_CAPTURE_FRAGMENT_MAGIC: u32 = 0x4e564631;
