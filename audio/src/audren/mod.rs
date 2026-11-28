//! audren:u parameters, update records, and the server-side renderer.
//!
//! Record sizes match the `_Static_assert`s in `runtime/audren.h`.

mod bus;
mod parameter;
mod renderer;
mod update;
mod voice;
mod wave;

pub use bus::*;
pub use parameter::*;
pub use renderer::*;
pub use voice::*;
pub use wave::*;

pub const MIX_BUSES: usize = 24;
pub const VOICE_CHANNELS: usize = 6;
pub const WAVE_BUFFERS: usize = 4;
pub const BIQUADS: usize = 2;

/// Little-endian `"REV0"`. [`revision`] adds the revision in the top byte.
pub const REV_TAG: u32 = 0x3056_4552;
pub const WORK_BUFFER_BYTES: u32 = 0x1_0000;
pub const BEHAVIOR_OUT_BYTES: u32 = 0xb0;
pub const RENDER_INFO_OUT_BYTES: u32 = 0x10;

pub const fn revision(n: u32) -> u32 {
    REV_TAG.wrapping_add(n << 24)
}

/// Revision digit stored as an offset from `'0'` in the top byte.
pub const fn revision_number(revision: u32) -> u32 {
    let byte = revision >> 24;
    if byte >= b'0' as u32 {
        byte - b'0' as u32
    } else {
        0
    }
}
