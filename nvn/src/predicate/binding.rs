//! The original conditional body owns its unconditional compare and any
//! old-byte preservation copies required between the compare and its actions.
use super::{Comparison, Gate};
use crate::{
    Device, Error, PhysicalSlice,
    commands::{CopyOrigin, Op},
};
use std::sync::Arc;

pub(crate) struct Binding(Box<Prelude>);

struct Prelude {
    compare: Op,
    uploads: Box<[Op]>,
    preservation: Box<[Op]>,
}

impl Binding {
    pub(super) fn new(
        device: &Device,
        compare: Arc<Comparison>,
        preservation: &[(PhysicalSlice, PhysicalSlice)],
    ) -> Result<Self, Error> {
        Ok(Self(Box::new(Prelude {
            compare: Op::Compare(compare),
            uploads: Box::default(),
            preservation: copies(device, preservation)?,
        })))
    }

    pub(crate) fn uploads(&self) -> &[Op] {
        &self.0.uploads
    }

    fn compare(&self) -> &Comparison {
        let Op::Compare(comparison) = &self.0.compare else {
            unreachable!("predicate binding owns its comparison")
        };
        comparison
    }

    pub(crate) fn gate(&self) -> &Gate {
        self.compare().gate()
    }

    pub(crate) fn ops(&self) -> impl Iterator<Item = &Op> {
        std::iter::once(&self.0.compare).chain(self.0.preservation.iter())
    }

    pub(crate) fn len(&self) -> usize {
        self.0.uploads.len() + 1 + self.0.preservation.len()
    }

    pub(crate) fn owned_input_bytes(&self) -> usize {
        size_of::<Prelude>() + size_of_val(&*self.0.uploads) + size_of_val(&*self.0.preservation)
    }

    pub(crate) fn reads(&self) -> impl Iterator<Item = &PhysicalSlice> {
        self.compare().reads.iter().flatten()
    }
}

fn copies(device: &Device, ranges: &[(PhysicalSlice, PhysicalSlice)]) -> Result<Box<[Op]>, Error> {
    ranges
        .iter()
        .map(|(src, dst)| {
            if !Arc::ptr_eq(device.context(), &src.span.buffer.ctx)
                || !Arc::ptr_eq(device.context(), &dst.span.buffer.ctx)
            {
                return Err(Error::WrongDevice);
            }
            if !src.is_captured_upload()
                || !dst.is_pool_slice()
                || !dst.writable
                || src.size() != dst.size()
                || src.span.overlaps(&dst.span)
            {
                return Err(Error::Invalid("invalid predicate upload"));
            }
            Ok(Op::Copy {
                src: src.span.clone(),
                dst: dst.span.clone(),
                origin: CopyOrigin::Operand,
            })
        })
        .collect()
}

impl super::RenderCondition {
    pub fn body(&self) -> &crate::Program {
        &self.draw.original
    }

    pub fn selected_launches(&self) -> usize {
        self.draw.launches.len()
    }

    pub fn mapping_identity(&self, caller: u64) -> Option<usize> {
        let slice = self.binding.reads().find(|slice| {
            slice
                .diagnostic_guest_address()
                .is_some_and(|start| caller >= start && caller - start < slice.size())
        })?;
        slice.mapping_witnesses().next().map(|w| w.identity())
    }

    pub fn seed_operands(
        &mut self,
        device: &Device,
        ranges: &[(PhysicalSlice, PhysicalSlice)],
    ) -> Result<(), Error> {
        if !Arc::ptr_eq(device.context(), &self.draw.original.0.ctx) {
            return Err(Error::WrongDevice);
        }
        if !self.binding.0.uploads.is_empty() {
            return Err(Error::Invalid("render predicate operands already seeded"));
        }
        self.binding.0.uploads = copies(device, ranges)?;
        Ok(())
    }
}
