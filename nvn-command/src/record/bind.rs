//! Vertex, buffer, texture-handle, and fixed-function state records.

use super::{BindStateKind, GuestAddr, Operand, ProgramSerial, StencilField};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BufferRange {
    pub address: GuestAddr,
    pub size: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DescriptorPoolRef {
    pub addr: GuestAddr,
    pub count: u32,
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

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SetPool {
    pub pool: DescriptorPoolRef,
}
