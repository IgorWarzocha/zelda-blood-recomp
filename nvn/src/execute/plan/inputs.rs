//! Compare only admitted buffer operands. Private immutable roots have no
//! device writer and remain owned by the invocation, outside this shape.
use super::*;
use crate::{
    PhysicalSlice,
    hazards::{Scope, Uses},
};

pub(super) struct Inputs {
    pub(super) rows: Vec<(PhysicalSlice, Scope)>,
    pub uses: Arc<[crate::hazards::Use]>,
    pub shader_writes: bool,
}

impl Inputs {
    pub fn new(p: &Pipeline, packet: &ShaderPacket, action: &Action) -> Self {
        let mut rows = Vec::new();
        let mut uses = Uses::default();
        let mut shader_writes = false;
        buffers::visit(p, packet, action, |slice, scope| {
            rows.push((slice.clone(), scope));
            shader_writes |= scope.write;
            uses.add(&slice.span, scope);
        });
        Self {
            rows,
            uses: uses.finish().into(),
            shader_writes,
        }
    }

    pub fn matches(&self, p: &Pipeline, packet: &ShaderPacket, action: &Action) -> bool {
        let mut expected = self.rows.iter();
        let mut equal = true;
        buffers::visit(p, packet, action, |slice, scope| {
            equal &= expected
                .next()
                .is_some_and(|(prior, old)| *old == scope && prior.same_range(slice));
        });
        equal && expected.next().is_none()
    }

    pub fn refers_to(&self, query: &impl ResourceQuery) -> bool {
        self.rows.iter().any(|(range, _)| range.referred_by(query))
    }

    pub fn bytes(&self) -> usize {
        std::mem::size_of::<Self>()
            + self.rows.capacity() * std::mem::size_of::<(PhysicalSlice, Scope)>()
            + std::mem::size_of_val(self.uses.as_ref())
    }
}
