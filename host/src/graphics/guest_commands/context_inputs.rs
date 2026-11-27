//! Inherited operands qualifying native variants of draw-free lists.
use super::{
    bindings::{ComputeNeeds, Registers},
    graphics::Graphics,
    list::Context,
    texture_copy::Strides,
};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Inputs {
    clear: ClearNeeds,
    compute: ComputeNeeds,
    rows: bool,
    images: bool,
}

impl Inputs {
    pub fn note_strides(&mut self, local: Strides) {
        self.rows |= local.row.is_none();
        self.images |= local.image.is_none();
    }

    pub fn note_clear(&mut self, local: &Graphics) {
        self.clear.0 |= ClearNeeds::ALL.without(local).0;
    }

    pub fn note_compute(&mut self, local: &Registers) {
        self.compute.note(&local.patch);
    }

    pub fn include(&mut self, child: &Self, prefix: &Context) {
        self.clear.0 |= child.clear.without(&prefix.graphics).0;
        self.compute
            .include(&child.compute, &prefix.registers.patch);
        self.rows |= child.rows && prefix.strides.row.is_none();
        self.images |= child.images && prefix.strides.image.is_none();
    }

    pub fn equal(&self, a: &Context, b: &Context) -> bool {
        (!self.rows || a.strides.row == b.strides.row)
            && (!self.images || a.strides.image == b.strides.image)
            && (Arc::ptr_eq(&a.graphics, &b.graphics) || self.clear.equal(&a.graphics, &b.graphics))
            && (Arc::ptr_eq(&a.registers, &b.registers)
                || self.compute.equal(&a.registers, &b.registers))
    }
}

#[derive(Default, Clone, Copy)]
struct ClearNeeds(u8);

impl ClearNeeds {
    const SCISSOR: u8 = 1;
    const RENDER: u8 = 2;
    const CONDITION: u8 = 4;
    const TARGETS: u8 = 8;
    const ALL: Self = Self(Self::SCISSOR | Self::RENDER | Self::CONDITION | Self::TARGETS);

    fn without(self, local: &Graphics) -> Self {
        let overwritten = u8::from(local.scissor.is_some()) * Self::SCISSOR
            | u8::from(local.render_enable.is_some()) * Self::RENDER
            | u8::from(local.condition.is_some()) * Self::CONDITION
            | u8::from(local.targets.is_some()) * Self::TARGETS;
        Self(self.0 & !overwritten)
    }

    fn equal(self, a: &Graphics, b: &Graphics) -> bool {
        let target = |state: &Graphics| state.targets.as_ref().map(Arc::as_ptr);
        (self.0 & Self::SCISSOR == 0 || a.scissor == b.scissor)
            && (self.0 & Self::RENDER == 0 || a.render_enable == b.render_enable)
            && (self.0 & Self::CONDITION == 0 || a.condition == b.condition)
            && (self.0 & Self::TARGETS == 0 || target(a) == target(b))
    }
}
