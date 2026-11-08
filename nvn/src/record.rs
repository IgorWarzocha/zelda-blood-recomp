//! Host-side command recordings.
//!
//! A command handle addresses one finished copy: `Begin`, body records, `End`.
//! Called recordings are inlined, so a finished copy contains neither `Jump`
//! nor `Call`. A deferred operand is a guest source read at submit preparation.
//! Records in the copy are 8-byte aligned; `size` counts the header and payload.

/// Recorded-command operation that this scaffold does not perform yet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Unimplemented,
}

/// Guest address. On the current runtime these equal host addresses.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct GuestAddr(u64);

impl GuestAddr {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn value(self) -> u64 {
        self.0
    }
}

/// Host copy of one finished recording.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct CommandHandle(u64);

impl CommandHandle {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn value(self) -> u64 {
        self.0
    }
}

/// Texture initialization serial. Replay finds the host texture by this serial.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct TextureSerial(u64);

impl TextureSerial {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn value(self) -> u64 {
        self.0
    }
}

/// Program initialization serial. Replay finds the resolved program by this serial.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ProgramSerial(u64);

impl ProgramSerial {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn value(self) -> u64 {
        self.0
    }
}

/// Immediate value, or a guest source read when the handle is prepared for submit.
#[derive(Clone, Debug, PartialEq)]
pub enum Operand<T> {
    Immediate(T),
    Deferred(GuestAddr),
}

pub const RECORD_ALIGN: u32 = 8;
pub const OP_COUNT: u32 = 56;
pub const VIRTUAL_POOL_PAGE: u64 = 0x1_0000;
pub const DESCRIPTOR_BYTES: u32 = 32;

pub const POOL_MAGIC: u32 = u32::from_le_bytes(*b"POOL");
pub const TEXTURE_MAGIC: u32 = u32::from_le_bytes(*b"TEX\0");
pub const SAMPLER_MAGIC: u32 = u32::from_le_bytes(*b"SMP\0");
pub const PROGRAM_MAGIC: u32 = u32::from_le_bytes(*b"PROG");
pub const WINDOW_MAGIC: u32 = u32::from_le_bytes(*b"WIND");
pub const COMMAND_BUFFER_MAGIC: u32 = u32::from_le_bytes(*b"CMDB");
/// Prefix magic of a live recording copy (`CMDCOPY`).
pub const COPY_MAGIC: u64 = u64::from_le_bytes(*b"CMDCOPY\0");

/// Offsets NVN 55 inline fast paths read in the guest command-buffer object.
/// The C recorder keeps the cursor and end from ever fitting, so those paths
/// fall through to the API.
pub const COMMAND_BUFFER_DIRTY_FLAG: usize = 0x10;
pub const COMMAND_BUFFER_INLINE_CURSOR: usize = 0x20;
pub const COMMAND_BUFFER_INLINE_END: usize = 0x28;

/// Combined texture/sampler handle: texture id in the low 20 bits, sampler id in the next 12.
pub const fn texture_index(handle: u64) -> u32 {
    (handle & 0x000f_ffff) as u32
}

pub const fn sampler_index(handle: u64) -> u32 {
    ((handle >> 20) & 0x0fff) as u32
}

/// Opcode stored in the first field of a record header. Values match `nvn_obj.h`.
#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Op {
    End = 0,
    Jump = 1,
    Begin = 2,
    Call = 3,
    SignalEvent = 4,
    ReportCounter = 5,
    CopyB2B = 6,
    UpdateUb = 7,
    SetRt = 8,
    ClearColor = 9,
    ClearDs = 10,
    Viewports = 11,
    Scissor = 12,
    DepthRange = 13,
    BindProgram = 14,
    BindState = 15,
    BindVattr = 16,
    BindVstream = 17,
    BindVbuf = 18,
    BindUbo = 19,
    BindSsbo = 20,
    BindTex = 21,
    BindSamp = 22,
    Stencil = 23,
    PolyOffset = 24,
    Draw = 25,
    DrawIdx = 26,
    Dispatch = 27,
    Barrier = 28,
    SetTexPool = 29,
    SetSampPool = 30,
    CopyB2T = 31,
    CopyStride = 32,
    BlendColor = 33,
    CopyT2B = 34,
    BindImg = 35,
    CopyT2T = 36,
    ResetCounter = 37,
    ClearTex = 38,
    DepthClamp = 39,
    RenderEnable = 40,
    RasterDiscard = 41,
    RenderCond = 42,
    PrimRestart = 43,
    DrawIdxInd = 44,
    DispatchInd = 45,
    ClearBuf = 46,
    PushConst = 47,
    WaitSync = 48,
    GeometryMode = 49,
    DrawMesh = 50,
    DrawMeshInd = 51,
    BindVrsImage = 52,
    VrsPalette = 53,
    VrsMode = 54,
    WaitEvent = 55,
}

const OP_NAMES: [&str; OP_COUNT as usize] = [
    "END",
    "JUMP",
    "BEGIN",
    "CALL",
    "SIGNAL_EVENT",
    "REPORT_COUNTER",
    "COPY_B2B",
    "UPDATE_UB",
    "SET_RT",
    "CLEAR_COLOR",
    "CLEAR_DS",
    "VIEWPORTS",
    "SCISSOR",
    "DEPTH_RANGE",
    "BIND_PROGRAM",
    "BIND_STATE",
    "BIND_VATTR",
    "BIND_VSTREAM",
    "BIND_VBUF",
    "BIND_UBO",
    "BIND_SSBO",
    "BIND_TEX",
    "BIND_SAMP",
    "STENCIL",
    "POLY_OFFSET",
    "DRAW",
    "DRAW_IDX",
    "DISPATCH",
    "BARRIER",
    "SET_TEX_POOL",
    "SET_SAMP_POOL",
    "COPY_B2T",
    "COPY_STRIDE",
    "BLEND_COLOR",
    "COPY_T2B",
    "BIND_IMG",
    "COPY_T2T",
    "RESET_COUNTER",
    "CLEAR_TEX",
    "DEPTH_CLAMP",
    "RENDER_ENABLE",
    "RASTER_DISCARD",
    "RENDER_COND",
    "PRIM_RESTART",
    "DRAW_IDX_IND",
    "DISPATCH_IND",
    "CLEAR_BUF",
    "PUSH_CONST",
    "WAIT_SYNC",
    "GEOMETRY_MODE",
    "DRAW_MESH",
    "DRAW_MESH_IND",
    "BIND_VRS_IMAGE",
    "VRS_PALETTE",
    "VRS_MODE",
    "WAIT_EVENT",
];

const _: () = assert!(Op::End as u32 == 0 && Op::WaitEvent as u32 + 1 == OP_COUNT);

impl Op {
    /// C trace name, the same strings as `nvn_op_name`.
    pub const fn name(self) -> &'static str {
        OP_NAMES[self as usize]
    }

    pub const fn from_raw(op: u32) -> Option<Self> {
        Some(match op {
            0 => Self::End,
            1 => Self::Jump,
            2 => Self::Begin,
            3 => Self::Call,
            4 => Self::SignalEvent,
            5 => Self::ReportCounter,
            6 => Self::CopyB2B,
            7 => Self::UpdateUb,
            8 => Self::SetRt,
            9 => Self::ClearColor,
            10 => Self::ClearDs,
            11 => Self::Viewports,
            12 => Self::Scissor,
            13 => Self::DepthRange,
            14 => Self::BindProgram,
            15 => Self::BindState,
            16 => Self::BindVattr,
            17 => Self::BindVstream,
            18 => Self::BindVbuf,
            19 => Self::BindUbo,
            20 => Self::BindSsbo,
            21 => Self::BindTex,
            22 => Self::BindSamp,
            23 => Self::Stencil,
            24 => Self::PolyOffset,
            25 => Self::Draw,
            26 => Self::DrawIdx,
            27 => Self::Dispatch,
            28 => Self::Barrier,
            29 => Self::SetTexPool,
            30 => Self::SetSampPool,
            31 => Self::CopyB2T,
            32 => Self::CopyStride,
            33 => Self::BlendColor,
            34 => Self::CopyT2B,
            35 => Self::BindImg,
            36 => Self::CopyT2T,
            37 => Self::ResetCounter,
            38 => Self::ClearTex,
            39 => Self::DepthClamp,
            40 => Self::RenderEnable,
            41 => Self::RasterDiscard,
            42 => Self::RenderCond,
            43 => Self::PrimRestart,
            44 => Self::DrawIdxInd,
            45 => Self::DispatchInd,
            46 => Self::ClearBuf,
            47 => Self::PushConst,
            48 => Self::WaitSync,
            49 => Self::GeometryMode,
            50 => Self::DrawMesh,
            51 => Self::DrawMeshInd,
            52 => Self::BindVrsImage,
            53 => Self::VrsPalette,
            54 => Self::VrsMode,
            55 => Self::WaitEvent,
            _ => return None,
        })
    }
}

/// First eight bytes of every record. `size` includes this header and is a multiple of [`RECORD_ALIGN`].
#[repr(C)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RecordHeader {
    pub op: u32,
    pub size: u32,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EventSignalMode {
    Write = 0,
    Add = 1,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EventWaitMode {
    Equal = 0,
    GequalWrap = 1,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShaderStage {
    Vertex = 0,
    Fragment = 1,
    Geometry = 2,
    TessControl = 3,
    TessEvaluation = 4,
    Compute = 5,
}

#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BindStateKind {
    Blend = 0,
    Color = 1,
    ChannelMask = 2,
    Multisample = 3,
    Polygon = 4,
    DepthStencil = 5,
    PointSize = 6,
    AlphaRef = 7,
}

/// Which stencil field a `Stencil` record writes.
#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StencilField {
    ValueMask = 0,
    WriteMask = 1,
    Reference = 2,
}

/// `RenderEnableConditional`: compare the two counter values at `addr` and `addr + 16`.
#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CounterCompare {
    Equal = 0,
    NotEqual = 1,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BufferRange {
    pub address: GuestAddr,
    pub size: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CopyRegion {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub width: i32,
    pub height: i32,
    pub depth: i32,
}

/// Logical view of the 16-byte guest texture view. Not an in-guest overlay.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TextureView {
    pub base_level: u8,
    pub levels: u8,
    pub min_layer: u16,
    pub layers: u16,
    pub format: u16,
    pub target: u8,
    pub swizzle: [u8; 4],
    pub depth_stencil_mode: u8,
    pub set_levels: bool,
    pub set_layers: bool,
    pub set_format: bool,
    pub set_target: bool,
    pub set_swizzle: bool,
    pub set_depth_stencil_mode: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DescriptorPoolRef {
    pub addr: GuestAddr,
    pub count: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewport {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub near: f32,
    pub far: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AttachedTexture {
    pub serial: TextureSerial,
    pub view: Option<TextureView>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct JumpTarget {
    pub target: GuestAddr,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SignalEvent {
    pub storage: GuestAddr,
    pub mode: EventSignalMode,
    pub value: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WaitEvent {
    pub storage: GuestAddr,
    pub mode: EventWaitMode,
    pub value: u32,
}

impl WaitEvent {
    /// `GequalWrap` is a signed 32-bit delta. `Equal` is an exact match.
    pub const fn satisfied(self, value: u32) -> bool {
        match self.mode {
            EventWaitMode::GequalWrap => (value.wrapping_sub(self.value) as i32) >= 0,
            EventWaitMode::Equal => value == self.value,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReportCounter {
    pub counter_type: u64,
    pub address: GuestAddr,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResetCounter {
    pub counter_type: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CopyBuffer {
    pub src: GuestAddr,
    pub dst: GuestAddr,
    pub size: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct UpdateUniform {
    pub dst: GuestAddr,
    pub data: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SetRenderTargets {
    pub count: i32,
    pub color: [Option<AttachedTexture>; 8],
    pub depth: Option<AttachedTexture>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClearColor {
    pub index: i32,
    pub mask: i32,
    pub rgba: [f32; 4],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClearDepthStencil {
    pub depth: f32,
    pub depth_mask: i32,
    pub stencil: i32,
    pub stencil_mask: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewports {
    pub first: i32,
    pub count: i32,
    pub viewports: [Viewport; 16],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Scissor {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DepthRange {
    pub near: f32,
    pub far: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BindProgram {
    pub program: ProgramSerial,
    pub stages: i32,
}

/// Opaque guest state bytes. `kind` selects blend, color, channel mask, multisample, polygon, depth/stencil, point size, or alpha ref.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BindState {
    pub kind: BindStateKind,
    pub bytes: [u8; 0x18],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BindVertexAttrib {
    pub first: i32,
    pub count: i32,
    pub state: [u32; 16],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct VertexStream {
    pub stride: u32,
    pub divisor: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BindVertexStream {
    pub first: i32,
    pub count: i32,
    pub streams: [VertexStream; 16],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BindVertexBuffer {
    pub first: i32,
    pub count: i32,
    pub ranges: [BufferRange; 16],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BindBuffer {
    pub stage: i32,
    pub index: i32,
    pub address: GuestAddr,
    pub size: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct BindHandles {
    pub stage: i32,
    pub first: i32,
    pub count: i32,
    pub handles: Operand<[u64; 32]>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Stencil {
    pub face: i32,
    pub value_mask: i32,
    pub mask: i32,
    pub reference: i32,
    pub field: StencilField,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PolygonOffset {
    pub factor: f32,
    pub units: f32,
    pub clamp: f32,
}

/// `instances == 0` means one instance.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Draw {
    pub primitive: i32,
    pub first: i32,
    pub count: i32,
    pub base_instance: i32,
    pub instances: i32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DrawIndexed {
    pub primitive: i32,
    pub index_type: i32,
    pub count: i32,
    pub base_vertex: i32,
    pub base_instance: i32,
    pub instances: i32,
    pub index_buffer: GuestAddr,
}

/// `caller` is the guest return address of the dispatch site.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Dispatch {
    pub x: i32,
    pub y: i32,
    pub z: i32,
    pub caller: GuestAddr,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Barrier {
    pub bits: i32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SetPool {
    pub pool: DescriptorPoolRef,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CopyBufferToTexture {
    pub source: GuestAddr,
    pub texture: TextureSerial,
    pub view: Option<TextureView>,
    pub region: CopyRegion,
    pub flags: i32,
}

/// Same payload shape as buffer-to-texture. `destination` is the buffer address.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CopyTextureToBuffer {
    pub texture: TextureSerial,
    pub view: Option<TextureView>,
    pub region: CopyRegion,
    pub destination: GuestAddr,
    pub flags: i32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CopyStride {
    pub stride: i64,
    pub image: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlendColor {
    pub rgba: [f32; 4],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CopyTexture {
    pub src: TextureSerial,
    pub dst: TextureSerial,
    pub src_view: Option<TextureView>,
    pub dst_view: Option<TextureView>,
    pub src_region: CopyRegion,
    pub dst_region: CopyRegion,
    pub flags: i32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ClearTexel {
    Float([f32; 4]),
    Uint([u32; 4]),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClearTexture {
    pub texture: TextureSerial,
    pub view: Option<TextureView>,
    pub region: CopyRegion,
    pub mask: i32,
    pub color: ClearTexel,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Flag {
    pub enabled: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RenderCondition {
    pub compare: CounterCompare,
    pub address: GuestAddr,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PrimitiveRestart {
    pub enabled: bool,
    pub index: u32,
}

/// Indirect arguments are read by the GPU when the draw runs, not while recording.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DrawIndexedIndirect {
    pub primitive: i32,
    pub index_type: i32,
    pub index_buffer: GuestAddr,
    pub indirect: GuestAddr,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DispatchIndirect {
    pub indirect: GuestAddr,
    pub caller: GuestAddr,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ClearBuffer {
    pub address: GuestAddr,
    pub size: u64,
    pub value: u32,
}

/// Root-table push into constant bank 24. `compute` selects the compute pipeline.
/// Deferred words are read into the 64-word slot at submit.
#[derive(Clone, Debug, PartialEq)]
pub struct PushConstants {
    pub compute: bool,
    pub table: i32,
    pub offset: i32,
    pub bytes: i32,
    pub words: Operand<[u32; 64]>,
}

/// The sync object stays alive through submit preparation. Replay does not read it after that returns.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WaitSync {
    pub sync: GuestAddr,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GeometryMode {
    pub mode: i32,
}

/// Mesh launches keep guest dimensions. A 3D record flattens xyz and stores the original dimensions.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DrawMesh {
    pub first: u32,
    pub count: [u32; 3],
    pub is_3d: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DrawMeshIndirect {
    pub address: GuestAddr,
    pub count_address: GuestAddr,
    pub max_draws: i32,
    pub stride: i32,
    pub is_3d: bool,
    pub has_count: bool,
    pub multi: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BindShadingRateImage {
    pub texture: TextureSerial,
    pub view: Option<TextureView>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShadingRatePalette {
    pub packed: u64,
    pub index: u32,
    pub enabled: bool,
}

/// One logical record. The finished handle is a sequence of these, not a guest command buffer.
#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    End,
    Jump(JumpTarget),
    Begin,
    Call(JumpTarget),
    SignalEvent(SignalEvent),
    ReportCounter(ReportCounter),
    CopyB2B(CopyBuffer),
    UpdateUb(UpdateUniform),
    SetRt(SetRenderTargets),
    ClearColor(ClearColor),
    ClearDs(ClearDepthStencil),
    Viewports(Viewports),
    Scissor(Scissor),
    DepthRange(DepthRange),
    BindProgram(BindProgram),
    BindState(BindState),
    BindVattr(BindVertexAttrib),
    BindVstream(BindVertexStream),
    BindVbuf(BindVertexBuffer),
    BindUbo(BindBuffer),
    BindSsbo(BindBuffer),
    BindTex(BindHandles),
    BindSamp(BindHandles),
    Stencil(Stencil),
    PolyOffset(PolygonOffset),
    Draw(Draw),
    DrawIdx(DrawIndexed),
    Dispatch(Dispatch),
    Barrier(Barrier),
    SetTexPool(SetPool),
    SetSampPool(SetPool),
    CopyB2T(CopyBufferToTexture),
    CopyStride(CopyStride),
    BlendColor(BlendColor),
    CopyT2B(CopyTextureToBuffer),
    BindImg(BindHandles),
    CopyT2T(CopyTexture),
    ResetCounter(ResetCounter),
    ClearTex(ClearTexture),
    DepthClamp(Flag),
    RenderEnable(Flag),
    RasterDiscard(Flag),
    RenderCond(RenderCondition),
    PrimRestart(PrimitiveRestart),
    DrawIdxInd(DrawIndexedIndirect),
    DispatchInd(DispatchIndirect),
    ClearBuf(ClearBuffer),
    PushConst(PushConstants),
    WaitSync(WaitSync),
    GeometryMode(GeometryMode),
    DrawMesh(DrawMesh),
    DrawMeshInd(DrawMeshIndirect),
    BindVrsImage(BindShadingRateImage),
    VrsPalette(ShadingRatePalette),
    VrsMode(Flag),
    WaitEvent(WaitEvent),
}

impl Body {
    pub fn op(&self) -> Op {
        match self {
            Self::End => Op::End,
            Self::Jump(_) => Op::Jump,
            Self::Begin => Op::Begin,
            Self::Call(_) => Op::Call,
            Self::SignalEvent(_) => Op::SignalEvent,
            Self::ReportCounter(_) => Op::ReportCounter,
            Self::CopyB2B(_) => Op::CopyB2B,
            Self::UpdateUb(_) => Op::UpdateUb,
            Self::SetRt(_) => Op::SetRt,
            Self::ClearColor(_) => Op::ClearColor,
            Self::ClearDs(_) => Op::ClearDs,
            Self::Viewports(_) => Op::Viewports,
            Self::Scissor(_) => Op::Scissor,
            Self::DepthRange(_) => Op::DepthRange,
            Self::BindProgram(_) => Op::BindProgram,
            Self::BindState(_) => Op::BindState,
            Self::BindVattr(_) => Op::BindVattr,
            Self::BindVstream(_) => Op::BindVstream,
            Self::BindVbuf(_) => Op::BindVbuf,
            Self::BindUbo(_) => Op::BindUbo,
            Self::BindSsbo(_) => Op::BindSsbo,
            Self::BindTex(_) => Op::BindTex,
            Self::BindSamp(_) => Op::BindSamp,
            Self::Stencil(_) => Op::Stencil,
            Self::PolyOffset(_) => Op::PolyOffset,
            Self::Draw(_) => Op::Draw,
            Self::DrawIdx(_) => Op::DrawIdx,
            Self::Dispatch(_) => Op::Dispatch,
            Self::Barrier(_) => Op::Barrier,
            Self::SetTexPool(_) => Op::SetTexPool,
            Self::SetSampPool(_) => Op::SetSampPool,
            Self::CopyB2T(_) => Op::CopyB2T,
            Self::CopyStride(_) => Op::CopyStride,
            Self::BlendColor(_) => Op::BlendColor,
            Self::CopyT2B(_) => Op::CopyT2B,
            Self::BindImg(_) => Op::BindImg,
            Self::CopyT2T(_) => Op::CopyT2T,
            Self::ResetCounter(_) => Op::ResetCounter,
            Self::ClearTex(_) => Op::ClearTex,
            Self::DepthClamp(_) => Op::DepthClamp,
            Self::RenderEnable(_) => Op::RenderEnable,
            Self::RasterDiscard(_) => Op::RasterDiscard,
            Self::RenderCond(_) => Op::RenderCond,
            Self::PrimRestart(_) => Op::PrimRestart,
            Self::DrawIdxInd(_) => Op::DrawIdxInd,
            Self::DispatchInd(_) => Op::DispatchInd,
            Self::ClearBuf(_) => Op::ClearBuf,
            Self::PushConst(_) => Op::PushConst,
            Self::WaitSync(_) => Op::WaitSync,
            Self::GeometryMode(_) => Op::GeometryMode,
            Self::DrawMesh(_) => Op::DrawMesh,
            Self::DrawMeshInd(_) => Op::DrawMeshInd,
            Self::BindVrsImage(_) => Op::BindVrsImage,
            Self::VrsPalette(_) => Op::VrsPalette,
            Self::VrsMode(_) => Op::VrsMode,
            Self::WaitEvent(_) => Op::WaitEvent,
        }
    }
}

/// `true` while the handle's copy is still live.
pub fn handle_live(_handle: CommandHandle) -> Result<bool, Error> {
    Err(Error::Unimplemented)
}

/// Bytes from `Begin` through `End`, or `Ok(0)` once lookup exists and the handle is dead.
pub fn handle_bytes(_handle: CommandHandle) -> Result<u64, Error> {
    Err(Error::Unimplemented)
}

/// How many `QueueSubmitCommands` calls have been prepared.
pub fn submit_count() -> Result<u64, Error> {
    Err(Error::Unimplemented)
}

/// Resolve deferred binds and pushes for these handles before replay.
pub fn submit_prepare(_handles: &[CommandHandle]) -> Result<(), Error> {
    Err(Error::Unimplemented)
}

/// Like [`submit_prepare`], returning the handles replay should use.
/// A still-queued submission can force a clone that keeps its own deferred operands.
pub fn submit_prepare_async(_handles: &[CommandHandle]) -> Result<Vec<CommandHandle>, Error> {
    Err(Error::Unimplemented)
}
