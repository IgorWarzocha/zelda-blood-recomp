//! Guest Ampere programs to SPIR-V, with no Maxwell image and no `totk_xlate`.
//!
//! [`translate`] covers the stages and opcodes used by captured game programs.
//! The running nvn and vk pipeline does not call this crate yet.

#![forbid(unsafe_code)]

mod attribute;
mod blocks;
mod decode;
mod emit;
mod error;
mod instruction;
mod program;
mod spirv;

pub use error::Error;
pub use program::Stage;

/// SPIR-V 1.4 bytes for one guest Ampere program.
pub fn translate(control: &[u8], code: &[u8]) -> Result<Vec<u8>, Error> {
    let guest = program::decode(control, code)?;
    let insts = decode::decode(&guest.words)?;
    emit::module(&guest, &insts)
}

/// Vertex entry kept for callers that already ask for that stage.
pub fn translate_vertex(control: &[u8], code: &[u8]) -> Result<Vec<u8>, Error> {
    let module = translate(control, code)?;
    if !matches!(program::decode(control, code)?.stage, Stage::Vertex) {
        return Err(Error::NotVertex);
    }
    Ok(module)
}
