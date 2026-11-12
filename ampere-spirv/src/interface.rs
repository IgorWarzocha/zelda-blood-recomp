//! Native compiler/runtime contract. Guest addresses never name host storage.
//!
//! The root table and every address it names remain alive through physical
//! completion. Buffer access metadata is required even for descriptorless BDA
//! loads: an address is not a replacement for ownership or a queue dependency.

use crate::program::Stage;

pub const ABI_VERSION: u32 = 1;
pub const STAGE_COUNT: usize = 8;
pub const ROOT_PUSH_BYTES: u32 = 64;
pub const IMAGE_BINDING_STRIDE: u32 = 256;
pub const CBUF_COUNT: usize = 18;
pub const ROOT_CBUF_WORD: u32 = 4;
pub const ROOT_MEMORY_WORD: u32 = ROOT_CBUF_WORD + CBUF_COUNT as u32 * 4;
pub const ROOT_IMAGES_WORD: u32 = ROOT_MEMORY_WORD + 2;
pub const ROOT_FAULT_WORD: u32 = ROOT_IMAGES_WORD + 2;
pub const ROOT_WORDS: usize = (ROOT_FAULT_WORD + 4) as usize;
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
        ] {
            words[offset as usize] = address as u32;
            words[offset as usize + 1] = (address >> 32) as u32;
        }
        words[82] = self.alpha_reference;
        words[83] = self.first_mesh_group;
        words
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scalar {
    Float,
    Sint,
    Uint,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImageShape {
    D1,
    D2,
    D3,
    Cube,
    Buffer,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImageKind {
    Sampled,
    Storage,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ImageHandle {
    /// Native descriptor offsets are constant-bank words, not heap indices.
    Constant {
        bank: u8,
        byte: u32,
    },
    Register {
        index: u8,
        uniform: bool,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ImageUse {
    pub instruction: u32,
    pub opcode: u32,
    pub handle: ImageHandle,
    pub kind: ImageKind,
    /// Opcode-specific dimension bits; TXQ has no dimension operand. Use
    /// `dimension_hint` before constraining a registered descriptor's shape.
    pub dimension: u8,
    pub access: u32,
}

impl ImageUse {
    pub const fn dimension_hint(self) -> Option<u8> {
        if matches!(self.opcode, 0xb6f | 0x370) {
            None
        } else {
            Some(self.dimension)
        }
    }
}

/// Typed handle directory entry (16 bytes), sorted by (binding, guest_handle).
/// A type-specialized operation selects its binding, then resolves the guest
/// handle to the actual descriptor element. Unknown executed handles fault.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ImageMapEntry {
    pub guest_handle: u32,
    pub binding: u32,
    pub element: u32,
}

impl ImageMapEntry {
    pub fn words(self) -> [u32; 4] {
        [self.guest_handle, self.binding, self.element, 0]
    }
}

/// A compact typed descriptor declaration, specialized from real bindings.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImageBinding {
    pub binding: u32,
    pub count: u32,
    pub kind: ImageKind,
    pub shape: ImageShape,
    pub component: Scalar,
    pub arrayed: bool,
    pub multisampled: bool,
    /// Physical depth aspect; ordinary samples are legal too. The guest
    /// instruction independently selects comparison (Dref) sampling.
    pub depth: bool,
    pub format: u32,
    pub access: u32,
    /// Native instruction byte offsets sharing this exact specialized type.
    pub instructions: Vec<u32>,
    /// Buffer views have no VkImageView component mapping. Selectors are NVN
    /// zero/one/R/G/B/A = 0/1/2/3/4/5; ordinary image views apply their own map.
    pub texel_swizzle: [u8; 4],
}

/// Sampled images and samplers are separate descriptors. A dynamic native
/// handle selects texture20 and sampler12 independently, never a Cartesian
/// product of combined descriptors. Binding stage*256+255 is reserved here.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SamplerBinding {
    pub binding: u32,
    pub count: u32,
    /// Raw NVN S/T/R wrap modes in descriptor-element order. Modes 0/2/4
    /// require coordinate lowering alongside the host border sampler.
    pub address_modes: Vec<[u8; 3]>,
}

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
    pub constants: Vec<ConstantUse>,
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
    pub storage8: bool,
    pub storage16: bool,
    pub buffer_int64_atomics: bool,
    pub shared_int64_atomics: bool,
    pub storage_image_read_without_format: bool,
    pub storage_image_write_without_format: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GlobalRoot {
    /// Native byte offset of the global consumer, excluding SPH.
    pub instruction: u32,
    /// A statically addressed 64-bit guest pointer in this constant bank.
    pub bank: u8,
    pub byte: u32,
    pub access: u32,
    pub path: PointerPath,
}

pub const MAX_POINTER_DEPTH: usize = 4;

/// Exact signed offsets of source-proven 64-bit guest pointer loads. Runtime
/// follows only authoritative queued bytes/owners, never later CPU contents.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub struct PointerPath {
    pub offsets: [i32; MAX_POINTER_DEPTH],
    pub depth: u8,
}

impl PointerPath {
    pub fn pushed(mut self, offset: i32) -> Option<Self> {
        let slot = self.offsets.get_mut(usize::from(self.depth))?;
        *slot = offset;
        self.depth += 1;
        Some(self)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Analysis {
    pub program: ProgramInfo,
    pub constants: Vec<ConstantUse>,
    pub images: Vec<ImageUse>,
    pub global_access: u32,
    /// Proven constant-bank pointer origins. These do not assert execution or
    /// allocation extent: runtime admission requires actual coherent owners.
    pub global_roots: Vec<GlobalRoot>,
    /// Source-proven indexed CB64 pointer-table candidates. Runtime expansion
    /// is bounded by the actual queued bank's logical byte extent, not RAM.
    pub indexed_global_roots: Vec<IndexedGlobalRoot>,
    /// At least one global address cannot yet be expressed as a static CB64
    /// origin. Bound resources remain valid; this is not permission to map RAM.
    pub unresolved_global: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IndexedGlobalRoot {
    pub instruction: u32,
    pub bank: u8,
    /// First candidate byte (residue), strictly less than stride.
    pub byte: u32,
    /// Proven index congruence, not a guessed record layout.
    pub stride: u32,
    pub access: u32,
    pub path: PointerPath,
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
    /// Selected real compute-source first-fault operands; requires an extended verdict
    /// allocation. This never changes execution guards or resource admission.
    pub fault_capture: bool,
    /// Host-qualified F16 16x16x16 cooperative matrix, complete compute wave32.
    pub cooperative_matrix: bool,
    pub images: Vec<ImageBinding>,
    pub samplers: Vec<SamplerBinding>,
    pub inputs: Vec<Io>,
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
/// Optional same-first-fault tail: magic, raw instruction[4], GPR[64], UR[16],
/// P[7], UP[7], LocalInvocationId[3], WorkgroupId[3]. Header/cookie stay intact.
pub const FAULT_CAPTURE_WORDS: usize = 105;
pub const FAULT_CAPTURE_MAGIC: u32 = 0x4e565331;
