//! Exact buffer effects are invocation operands. Keep their canonical union,
//! not a historical cache of mutable ranges or duplicate physical-slice leases.
use super::*;

pub(super) struct Inputs {
    pub uses: Arc<[crate::hazards::Use]>,
    pub shader_writes: bool,
}

impl Inputs {
    pub fn new(capture: buffers::Capture) -> Self {
        let operands = capture.operands;
        let shader_writes = capture.shader_writes;
        let uses: Arc<[_]> = capture.finish().into();
        stats::input_effects(operands, uses.len());
        Self {
            uses,
            shader_writes,
        }
    }
}
