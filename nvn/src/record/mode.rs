//! Guest enumerations stored in command records, and the eight-byte record header.

/// First eight bytes of every record. `size` includes this header and is a multiple of 8.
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
    SampleMask = 8,
    LineWidth = 9,
    RecordingMode = 10,
    PatchSize = 11,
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
