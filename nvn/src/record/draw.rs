//! Draws, dispatches, and mesh launches.

use super::GuestAddr;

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
