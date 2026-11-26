//! Only cacheable (draw-free) lists need an inherited-input proof. A clear
//! reads its targets, enable, predicate and scissor; a dispatch reads stage 5.
use super::{bindings::ComputeNeeds, graphics::Graphics, list::Context, texture_copy::Strides};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Inputs {
    clear: u8,
    compute: ComputeNeeds,
    rows: bool,
    images: bool,
}

const TARGETS: u8 = 1;
const ENABLE: u8 = 2;
const CONDITION: u8 = 4;
const SCISSOR: u8 = 8;

fn inherited(graphics: &Graphics) -> u8 {
    u8::from(graphics.targets.is_none()) * TARGETS
        | u8::from(graphics.render_enable.is_none()) * ENABLE
        | u8::from(graphics.condition.is_none()) * CONDITION
        | u8::from(graphics.scissor.is_none()) * SCISSOR
}

impl Inputs {
    pub fn note_strides(&mut self, local: Strides) {
        self.rows |= local.row.is_none();
        self.images |= local.image.is_none();
    }

    pub fn clear(&mut self, graphics: &Graphics) {
        self.clear |= inherited(graphics);
    }

    pub fn dispatch(&mut self, prefix: &Context) {
        self.compute.note(&prefix.registers.patch);
    }

    pub fn include(&mut self, child: &Self, prefix: &Context) {
        if child.clear != 0 {
            self.clear |= child.clear & inherited(&prefix.graphics);
        }
        self.compute
            .include(&child.compute, &prefix.registers.patch);
        self.rows |= child.rows && prefix.strides.row.is_none();
        self.images |= child.images && prefix.strides.image.is_none();
    }

    pub fn equal(&self, a: &Context, b: &Context) -> bool {
        let graphics = |a: &Graphics, b: &Graphics| {
            (self.clear & TARGETS == 0
                || a.targets.as_ref().map(Arc::as_ptr) == b.targets.as_ref().map(Arc::as_ptr))
                && (self.clear & ENABLE == 0 || a.render_enable == b.render_enable)
                && (self.clear & CONDITION == 0 || a.condition == b.condition)
                && (self.clear & SCISSOR == 0 || a.scissor == b.scissor)
        };
        (!self.rows || a.strides.row == b.strides.row)
            && (!self.images || a.strides.image == b.strides.image)
            && (Arc::ptr_eq(&a.graphics, &b.graphics) || graphics(&a.graphics, &b.graphics))
            && (Arc::ptr_eq(&a.registers, &b.registers)
                || self.compute.equal(&a.registers, &b.registers))
    }
}
