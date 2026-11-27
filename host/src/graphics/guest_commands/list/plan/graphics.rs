//! Original state owners supply graphics values without merging a Context.
use super::LocalOwners;
use crate::graphics::guest_commands::{
    graphics::{Graphics, GraphicsRead, Stream, Targets, shading_rate::RateImage},
    predicate::Condition,
};
use crate::graphics::guest_shaders::Range;
use std::sync::Arc;

#[derive(Clone, Copy)]
pub(in crate::graphics::guest_commands) struct GraphicsProjection<'a> {
    pub(super) local: &'a Arc<LocalOwners>,
    pub(super) incoming: &'a Arc<Graphics>,
}

#[derive(Clone)]
pub(in crate::graphics::guest_commands) struct OwnedGraphicsProjection {
    local: Arc<LocalOwners>,
    incoming: Arc<Graphics>,
}

impl GraphicsProjection<'_> {
    pub(super) fn owned(&self) -> OwnedGraphicsProjection {
        OwnedGraphicsProjection {
            local: self.local.clone(),
            incoming: self.incoming.clone(),
        }
    }

    fn layers(&self) -> impl Iterator<Item = &Graphics> {
        self.local
            .layers()
            .map(|layer| layer.graphics.as_ref())
            .chain(std::iter::once(self.incoming.as_ref()))
    }
}

impl OwnedGraphicsProjection {
    fn layers(&self) -> impl Iterator<Item = &Graphics> {
        self.local
            .layers()
            .map(|layer| layer.graphics.as_ref())
            .chain(std::iter::once(self.incoming.as_ref()))
    }
}

macro_rules! scalar_fields {
    ($($name:ident: $value:ty),* $(,)?) => {$(
        fn $name(&self) -> Option<$value> {
            self.layers().find_map(|layer| layer.$name)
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
                depth_bias: [f32; 3],
                attributes: [u32; 16],
                streams: [Stream; 16],
            );
            fn targets(&self) -> Option<&Arc<Targets>> {
                self.layers().find_map(|layer| layer.targets.as_ref())
            }
            fn rate_image(&self) -> Option<&Option<RateImage>> {
                self.layers().find_map(|layer| layer.rate_image.as_ref())
            }
            fn palette(&self, index: usize) -> Option<u64> {
                self.layers().find_map(|layer| layer.palettes[index])
            }
            fn blend(&self, index: usize) -> Option<u64> {
                self.layers().find_map(|layer| layer.blend[index])
            }
            fn vertex(&self, index: usize) -> Option<Range> {
                self.layers().find_map(|layer| layer.vertices[index])
            }
            fn stencil(&self, face: usize) -> [Option<u32>; 3] {
                std::array::from_fn(|index| self.layers().find_map(|layer| layer.stencil[face][index]))
            }
        }
    };
}

graphics_read!(GraphicsProjection<'_>);
graphics_read!(OwnedGraphicsProjection);
