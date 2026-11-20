//! Projection of the holes in a list's local state. Computed at EndRecording
//! and composed through calls, so a changed queue state doesn't walk launches.
use super::{bindings::ShaderNeeds, graphics::Graphics, list::Context, texture_copy::Strides};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Inputs {
    graphics: FixedNeeds,
    shaders: ShaderNeeds,
    rows: bool,
    images: bool,
}

impl Inputs {
    pub fn note_strides(&mut self, local: Strides) {
        self.rows |= local.row.is_none();
        self.images |= local.image.is_none();
    }

    pub fn note(&mut self, draw: bool, clear: bool, stages: u8, prefix: &Context) {
        if draw || clear {
            self.graphics
                .include(FixedNeeds::required(draw).without(&prefix.graphics));
        }
        if stages != 0 {
            self.shaders.note(stages, &prefix.registers.patch);
        }
    }

    pub fn include(&mut self, child: &Self, prefix: &Context) {
        self.graphics
            .include(child.graphics.without(&prefix.graphics));
        self.shaders
            .include(&child.shaders, &prefix.registers.patch);
        self.rows |= child.rows && prefix.strides.row.is_none();
        self.images |= child.images && prefix.strides.image.is_none();
    }

    pub fn equal(&self, a: &Context, b: &Context) -> bool {
        (!self.rows || a.strides.row == b.strides.row)
            && (!self.images || a.strides.image == b.strides.image)
            && (Arc::ptr_eq(&a.graphics, &b.graphics)
                || self.graphics.equal(&a.graphics, &b.graphics))
            && (Arc::ptr_eq(&a.registers, &b.registers)
                || self.shaders.equal(&a.registers, &b.registers))
    }
}

#[derive(Default, Clone, Copy)]
struct FixedNeeds {
    fields: u32,
    blends: u16,
    palettes: u16,
    vertices: u16,
    stencil: [u16; 2],
}

macro_rules! fixed_fields {
    ($f:ident) => {
        $f!(
            (0, scissor),
            (1, render_enable),
            (2, viewport),
            (3, depth_range),
            (4, raster_discard),
            (5, depth_clamp),
            (6, restart),
            (7, geometry_mode),
            (8, color),
            (9, channel_mask),
            (10, polygon),
            (11, depth),
            (12, alpha_to_coverage),
            (13, blend_color),
            (14, sample_mask),
            (15, alpha_ref),
            (16, line_width),
            (17, point_size),
            (18, patch_size),
            (19, depth_bias),
            (20, attributes),
            (21, streams),
            (22, condition),
            (23, depth_bounds),
            (24, rate_image),
            (25, rate_viewport)
        )
    };
}

const TARGETS: u32 = 1 << 26;
const CLEAR: u32 = TARGETS | (1 << 22) | 0b11;

impl FixedNeeds {
    fn required(draw: bool) -> Self {
        if draw {
            Self {
                fields: (TARGETS << 1) - 1,
                blends: 255,
                palettes: u16::MAX,
                vertices: u16::MAX,
                stencil: [7; 2],
            }
        } else {
            Self {
                fields: CLEAR,
                ..Default::default()
            }
        }
    }

    fn without(mut self, local: &Graphics) -> Self {
        macro_rules! provided {
            ($(($bit:literal, $name:ident)),*) => {
                $(if local.$name.is_some() { self.fields &= !(1 << $bit); })*
            };
        }
        fixed_fields!(provided);
        if local.targets.is_some() {
            self.fields &= !TARGETS;
        }
        self.blends &= !slots(&local.blend);
        self.palettes &= !slots(&local.palettes);
        self.vertices &= !slots(&local.vertices);
        for (out, provided) in self.stencil.iter_mut().zip(&local.stencil) {
            *out &= !slots(provided);
        }
        self
    }

    fn include(&mut self, child: Self) {
        self.fields |= child.fields;
        self.blends |= child.blends;
        self.palettes |= child.palettes;
        self.vertices |= child.vertices;
        for (out, slot) in self.stencil.iter_mut().zip(child.stencil) {
            *out |= slot;
        }
    }

    fn equal(&self, a: &Graphics, b: &Graphics) -> bool {
        macro_rules! equal {
            ($(($bit:literal, $name:ident)),*) => {
                $(if self.fields & (1 << $bit) != 0 && a.$name != b.$name { return false; })*
            };
        }
        fixed_fields!(equal);
        let target = |state: &Graphics| state.targets.as_ref().map(Arc::as_ptr);
        (self.fields & TARGETS == 0 || target(a) == target(b))
            && equal_slots(self.blends, &a.blend, &b.blend)
            && equal_slots(self.palettes, &a.palettes, &b.palettes)
            && equal_slots(self.vertices, &a.vertices, &b.vertices)
            && self
                .stencil
                .iter()
                .zip(a.stencil.iter().zip(&b.stencil))
                .all(|(&needed, (a, b))| equal_slots(needed, a, b))
    }
}

fn slots<T>(source: &[Option<T>]) -> u16 {
    source.iter().enumerate().fold(0, |mask, (slot, value)| {
        mask | (u16::from(value.is_some()) << slot)
    })
}

fn equal_slots<T: PartialEq>(needed: u16, a: &[Option<T>], b: &[Option<T>]) -> bool {
    a.iter()
        .zip(b)
        .enumerate()
        .all(|(slot, (a, b))| needed & (1 << slot) == 0 || a == b)
}
