//! Reciprocal and reciprocal-square-root estimates backed by `blood/cpu_fp`
//! (scalar-only, zero `_setjmp` trap guards).

use crate::simd::{Vf32, Vf64};
use crate::state::Cpu;

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Estimate {
    Recpe = 0,
    Rsqrte = 1,
    Recpx = 2,
}

/// Single-precision estimate on the original value, without a published CPU.
#[inline]
pub fn estimate_s_fpcr(fpcr: u64, value: f32, kind: Estimate) -> f32 {
    blood_ffi::cpu_fp::estimate_s(fpcr, value, kind as u8)
}

/// Double-precision estimate on the original value, without a published CPU.
#[inline]
pub fn estimate_d_fpcr(fpcr: u64, value: f64, kind: Estimate) -> f64 {
    blood_ffi::cpu_fp::estimate_d(fpcr, value, kind as u8)
}

/// `recpe_s`.
pub fn recpe_s(cpu: &Cpu, value: f32) -> f32 {
    estimate_s_fpcr(cpu.fpcr, value, Estimate::Recpe)
}
/// `recpe_d`.
pub fn recpe_d(cpu: &Cpu, value: f64) -> f64 {
    estimate_d_fpcr(cpu.fpcr, value, Estimate::Recpe)
}
/// `rsqrte_s`.
pub fn rsqrte_s(cpu: &Cpu, value: f32) -> f32 {
    estimate_s_fpcr(cpu.fpcr, value, Estimate::Rsqrte)
}
/// `rsqrte_d`.
pub fn rsqrte_d(cpu: &Cpu, value: f64) -> f64 {
    estimate_d_fpcr(cpu.fpcr, value, Estimate::Rsqrte)
}
/// `recpx_s`.
pub fn recpx_s(cpu: &Cpu, value: f32) -> f32 {
    estimate_s_fpcr(cpu.fpcr, value, Estimate::Recpx)
}
/// `recpx_d`.
pub fn recpx_d(cpu: &Cpu, value: f64) -> f64 {
    estimate_d_fpcr(cpu.fpcr, value, Estimate::Recpx)
}

/// `vrecpe_s`.
pub fn vrecpe_s(cpu: &Cpu, value: Vf32) -> Vf32 {
    Vf32::from_lanes(value.0.map(|lane| recpe_s(cpu, lane)))
}
/// `vrecpe_d`.
pub fn vrecpe_d(cpu: &Cpu, value: Vf64) -> Vf64 {
    Vf64::from_lanes([recpe_d(cpu, value.0[0]), recpe_d(cpu, value.0[1])])
}
/// `vrsqrte_s`.
pub fn vrsqrte_s(cpu: &Cpu, value: Vf32) -> Vf32 {
    Vf32::from_lanes(value.0.map(|lane| rsqrte_s(cpu, lane)))
}
/// `vrsqrte_d`.
pub fn vrsqrte_d(cpu: &Cpu, value: Vf64) -> Vf64 {
    Vf64::from_lanes([rsqrte_d(cpu, value.0[0]), rsqrte_d(cpu, value.0[1])])
}
