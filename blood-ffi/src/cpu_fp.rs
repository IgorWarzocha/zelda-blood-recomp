//! Safe Rust wrapper around Blood `cpu_fp`.

use crate::ensure_thread;

unsafe extern "C" {
    fn zb_cpu_fp_estimate_s(fpcr: u64, bits: u32, kind: u8) -> u32;
    fn zb_cpu_fp_estimate_d(fpcr: u64, bits: u64, kind: u8) -> u64;
    fn zb_cpu_fp_round_d(bits: u64, rm: i32) -> u64;
}

#[inline]
pub fn estimate_s(fpcr: u64, value: f32, kind: u8) -> f32 {
    ensure_thread();
    // SAFETY: Pure scalar C-ABI call with no pointers or aliasing constraints.
    f32::from_bits(unsafe { zb_cpu_fp_estimate_s(fpcr, value.to_bits(), kind) })
}

#[inline]
pub fn estimate_d(fpcr: u64, value: f64, kind: u8) -> f64 {
    ensure_thread();
    // SAFETY: Pure scalar C-ABI call with no pointers or aliasing constraints.
    f64::from_bits(unsafe { zb_cpu_fp_estimate_d(fpcr, value.to_bits(), kind) })
}

#[inline]
pub fn round_d(value: f64, rm: i32) -> f64 {
    ensure_thread();
    // SAFETY: Pure scalar C-ABI call with no pointers or aliasing constraints.
    f64::from_bits(unsafe { zb_cpu_fp_round_d(value.to_bits(), rm) })
}
