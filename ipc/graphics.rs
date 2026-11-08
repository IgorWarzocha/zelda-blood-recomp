//! Graphics host overrides from `runtime/ov_gfx.c`.
//!
//! Records the guest `nv` allocator callbacks and graphics work memory, and
//! answers `nn::vi` display, layer, and native-window calls. No guest symbol
//! is replaced in this scaffold.

pub const SOURCES: &[&str] = &["runtime/ov_gfx.c"];

/// Unknown display or layer. Same numeric value the C override returns.
pub const VI_INVALID: crate::ResultCode = crate::ResultCode(0xF601);

/// Guest function pointers for `nv::SetGraphicsAllocator`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Allocator {
    pub alloc: u64,
    pub free: u64,
    pub realloc: u64,
    pub user: u64,
}

/// State `ov_nv_state` exposes to the NVN layer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NvState {
    pub graphics: Allocator,
    pub devtools: Allocator,
    pub memory: u64,
    pub memory_size: u64,
    pub initialized: bool,
}

pub fn install() -> Result<(), crate::Error> {
    Err(crate::Error::Unimplemented)
}
