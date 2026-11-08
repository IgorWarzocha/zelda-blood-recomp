//! Graphics host overrides from `runtime/ov_gfx.c`.

mod nv;
mod vi;

pub use nv::{Allocator, Bootstrap, Nv, NvState};
pub use vi::{Vi, HDR_ENABLED, HDR_PAPER_WHITE_NITS, VI_INVALID};

pub const SOURCES: &[&str] = &["runtime/ov_gfx.c"];
