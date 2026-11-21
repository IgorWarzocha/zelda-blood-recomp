//! Exact buffer effects are invocation operands. Keep their canonical union,
//! not a historical cache of mutable ranges or duplicate physical-slice leases.
use super::*;
use crate::hazards::Uses;

pub(super) struct Inputs {
    pub uses: Arc<[crate::hazards::Use]>,
    pub shader_writes: bool,
}

impl Inputs {
    pub fn new(p: &Pipeline, packet: &ShaderPacket, action: &Action) -> Self {
        let mut uses = Uses::default();
        let mut shader_writes = false;
        let mut operands = 0;
        buffers::visit(p, packet, action, |slice, scope| {
            operands += 1;
            shader_writes |= scope.write;
            uses.add(&slice.span, scope);
        });
        let uses: Arc<[_]> = uses.finish().into();
        stats::input_effects(operands, uses.len());
        Self {
            uses,
            shader_writes,
        }
    }
}
