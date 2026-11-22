//! Original state owners supply graphics values without merging a Context.
use crate::graphics::guest_commands::{
    graphics::{Graphics, GraphicsRead, Stream, Targets, shading_rate::RateImage},
    predicate::Condition,
};
use crate::graphics::guest_shaders::Range;
use std::sync::Arc;

#[derive(Clone, Copy)]
pub(in crate::graphics::guest_commands) struct GraphicsProjection<'a> {
    pub(super) local: &'a Arc<[Arc<Graphics>]>,
    pub(super) incoming: &'a Arc<Graphics>,
}

#[derive(Clone)]
pub(in crate::graphics::guest_commands) struct OwnedGraphicsProjection {
    local: Arc<[Arc<Graphics>]>,
    incoming: Arc<Graphics>,
}

impl GraphicsProjection<'_> {
    pub(super) fn owned(&self) -> OwnedGraphicsProjection {
        OwnedGraphicsProjection {
            local: self.local.clone(),
            incoming: self.incoming.clone(),
        }
    }
}

macro_rules! scalar_fields {
    ($($name:ident: $value:ty),* $(,)?) => {$(
        fn $name(&self) -> Option<$value> {
            self.local.iter().rev().find_map(|owner| owner.$name).or(self.incoming.$name)
        }
    )*};
}

macro_rules! graphics_read {
    ($owner:ty) => {
        impl GraphicsRead for $owner {
            scalar_fields!(
                viewport: [f32; 4],
                scissor: [i32; 4],
                depth_range: [f32; 2],
                depth_bounds: Option<[u32; 2]>,
                rate_viewport: bool,
                render_enable: bool,
                condition: Option<Condition>,
                raster_discard: bool,
                depth_clamp: bool,
                restart: Option<u32>,
                geometry_mode: u32,
                color: u32,
                channel_mask: u32,
                polygon: u32,
                depth: u64,
                alpha_to_coverage: bool,
                blend_color: [f32; 4],
                sample_mask: u32,
                alpha_ref: f32,
                line_width: f32,
                point_size: f32,
                patch_size: u32,
                depth_bias: [f32; 3],
                attributes: [u32; 16],
                streams: [Stream; 16],
            );
            fn targets(&self) -> Option<&Arc<Targets>> {
                self.local.iter().rev().find_map(|owner| owner.targets.as_ref()).or(self.incoming.targets.as_ref())
            }
            fn rate_image(&self) -> Option<&Option<RateImage>> {
                self.local.iter().rev().find_map(|owner| owner.rate_image.as_ref()).or(self.incoming.rate_image.as_ref())
            }
            fn palette(&self, index: usize) -> Option<u64> {
                self.local.iter().rev().find_map(|owner| owner.palettes[index]).or(self.incoming.palettes[index])
            }
            fn blend(&self, index: usize) -> Option<u64> {
                self.local.iter().rev().find_map(|owner| owner.blend[index]).or(self.incoming.blend[index])
            }
            fn vertex(&self, index: usize) -> Option<Range> {
                self.local.iter().rev().find_map(|owner| owner.vertices[index]).or(self.incoming.vertices[index])
            }
            fn stencil(&self, face: usize) -> [Option<u32>; 3] {
                std::array::from_fn(|index| {
                    self.local.iter().rev().find_map(|owner| owner.stencil[face][index]).or(self.incoming.stencil[face][index])
                })
            }
        }
    };
}

graphics_read!(GraphicsProjection<'_>);
graphics_read!(OwnedGraphicsProjection);
