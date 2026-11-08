//! System host overrides from `runtime/ov_system.c`.
//!
//! Answers `nn::oe`, applet, `am`, `prepo`, `nfp`, `err`, `aoc`, `pctl`,
//! `diag`, account, time, `nifm`, and `pl` on the host. `nifm` reports no
//! network. Nothing in this scaffold calls those services.

pub const SOURCES: &[&str] = &["runtime/ov_system.c"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OperationMode {
    Docked,
    Handheld,
}

/// `nn::oe::FocusState`. Values match the C override.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum FocusState {
    InFocus = 1,
    OutOfFocus = 2,
}

pub fn install() -> Result<(), crate::Error> {
    Err(crate::Error::Unimplemented)
}
