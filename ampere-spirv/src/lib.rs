//! Guest Ampere vertex programs to SPIR-V, without the Maxwell image or `totk_xlate`.
//!
//! [`translate_vertex`] accepts one NVN2 program whose captured body is a
//! straight-line vertex stage. Other stages and opcodes stay on the existing
//! translator until a later switch.

#![forbid(unsafe_code)]

mod attribute;
mod emit;
mod error;
mod instruction;
mod ops;
mod program;
mod spirv;

pub use error::Error;

/// SPIR-V 1.4 words for one real vertex stage, little-endian module bytes.
pub fn translate_vertex(control: &[u8], code: &[u8]) -> Result<Vec<u8>, Error> {
    let words = program::vertex(control, code)?;
    let effects = ops::decode(&words)?;
    emit::module(&effects)
}
