//! Read only the fields consumed by a draw, directly from its original owners.
use super::{Graphics, Range, RateImage, RenderMode, Stream, Targets, TextureBinding};
use std::sync::Arc;

macro_rules! graphics_read {
    ($($name:ident: $kind:ty),* $(,)?) => {
        pub(in crate::graphics::guest_commands) trait GraphicsRead: Send + Sync {
            $(fn $name(&self) -> Option<$kind>;)*
            fn targets(&self) -> Option<&Arc<Targets>>;
            fn rate_image(&self) -> Option<&Option<RateImage>>;
            fn palette(&self, index: usize) -> Option<u64>;
            fn blend(&self, index: usize) -> Option<u64>;
            fn vertex(&self, index: usize) -> Option<Range>;
            fn stencil(&self, face: usize) -> [Option<u32>; 3];

            fn render_disabled(&self) -> bool {
                self.render_mode() == Some(RenderMode::Disabled)
            }

            fn rate_source(&self) -> Option<&TextureBinding> {
                self.rate_image()?.as_ref().map(RateImage::source)
            }
        }

        impl GraphicsRead for Graphics {
            $(fn $name(&self) -> Option<$kind> { self.$name })*
            fn targets(&self) -> Option<&Arc<Targets>> { self.targets.as_ref() }
            fn rate_image(&self) -> Option<&Option<RateImage>> { self.rate_image.as_ref() }
            fn palette(&self, index: usize) -> Option<u64> { self.palettes[index] }
            fn blend(&self, index: usize) -> Option<u64> { self.blend[index] }
            fn vertex(&self, index: usize) -> Option<Range> { self.vertices[index] }
            fn stencil(&self, face: usize) -> [Option<u32>; 3] { self.stencil[face] }
        }

        impl<T: GraphicsRead + ?Sized> GraphicsRead for Arc<T> {
            $(fn $name(&self) -> Option<$kind> { self.as_ref().$name() })*
            fn targets(&self) -> Option<&Arc<Targets>> { self.as_ref().targets() }
            fn rate_image(&self) -> Option<&Option<RateImage>> { self.as_ref().rate_image() }
            fn palette(&self, index: usize) -> Option<u64> { self.as_ref().palette(index) }
            fn blend(&self, index: usize) -> Option<u64> { self.as_ref().blend(index) }
            fn vertex(&self, index: usize) -> Option<Range> { self.as_ref().vertex(index) }
            fn stencil(&self, face: usize) -> [Option<u32>; 3] { self.as_ref().stencil(face) }
        }
    };
}

graphics_read! {
    viewport: [f32; 4],
    scissor: [i32; 4],
    depth_range: [f32; 2],
    depth_bounds: Option<[u32; 2]>,
    rate_viewport: bool,
    render_mode: RenderMode,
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
}
