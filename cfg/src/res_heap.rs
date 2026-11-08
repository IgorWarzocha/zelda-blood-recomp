//! Extra texture-heap KiB for a frame above the shipped 1920x1080 and 1600x900.
//!
//! OoT adds nothing. A shipped-sized frame adds nothing. Otherwise both heaps
//! grow by the shipped allocator times the output's pixel ratio above 1080p
//! plus the scene's above 1600x900, rounded up to a KiB multiple of 1024 and
//! then to a 2 MiB byte boundary.

pub(crate) fn bigger(ow: u32, oh: u32, scene_set: bool) -> bool {
    ow != 1920 || oh != 1080 || scene_set
}

pub(crate) fn extra_kib(oot: bool, ow: u32, oh: u32, sw: u32, sh: u32, scene_set: bool) -> u64 {
    if oot || !bigger(ow, oh, scene_set) {
        return 0;
    }
    let grow = ((f64::from(ow) * f64::from(oh)) / (1920.0 * 1080.0) - 1.0).max(0.0)
        + ((f64::from(sw) * f64::from(sh)) / (1600.0 * 900.0) - 1.0).max(0.0);
    if grow <= 0.0 {
        return 0;
    }
    let scaled = (113_664.0 * (1.0 + grow) / 1024.0).ceil() as u64;
    scaled.wrapping_mul(1024).wrapping_sub(113_664)
}

pub(crate) fn extra_bytes(kib: u64) -> u64 {
    ((kib << 10) + 0x1f_ffff) & !0x1f_ffff
}
