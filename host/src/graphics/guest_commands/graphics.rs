//! NVN's fixed and dynamic graphics settings are command-list state, not
//! driver commands. Keep only each final override across list boundaries.
use super::{BootFault, Call, count, fault};
use crate::graphics::guest_memory::TextureBinding;
use crate::graphics::guest_shaders::Range;
use std::sync::{Arc, OnceLock};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Condition {
    pub address: u64,
    pub not_equal: bool,
}

impl Condition {
    pub fn new(compare: u32, address: u64) -> Result<Self, BootFault> {
        if compare > 1 || address % 8 != 0 {
            return Err(fault(("invalid render predicate", compare, address)));
        }
        Ok(Self {
            address,
            not_equal: compare == 1,
        })
    }
}

mod read {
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
}
pub(super) use read::GraphicsRead;
impl RateImage {
    pub(super) fn new(binding: TextureBinding) -> Self {
        Self(Arc::new(binding))
    }
}

pub(super) fn make_targets(
    colors: Vec<Option<TextureBinding>>,
    depth: Option<TextureBinding>,
) -> Arc<Targets> {
    Arc::new(Targets {
        colors: colors.into_boxed_slice(),
        depth,
        native: OnceLock::new(),
    })
}
pub(super) mod shading_rate {
    //! Palette writes are independent of the texture binding and take effect at draw.
    use super::*;

    const FULL: u64 = 0x5555_5555_5555_5555;

    #[derive(Clone)]
    pub(crate) struct RateImage(pub(super) Arc<TextureBinding>);

    impl RateImage {
        pub(in crate::graphics::guest_commands) fn source(&self) -> &TextureBinding {
            self.0.as_ref()
        }
    }

    impl PartialEq for RateImage {
        fn eq(&self, other: &Self) -> bool {
            Arc::ptr_eq(&self.0, &other.0)
        }
    }

    impl Graphics {
        pub(in crate::graphics::guest_commands) fn decode_palette(call: &Call<'_>) -> Result<(usize, u64), BootFault> {
            let x = &call.cpu.x;
            let index = count(x[1] as u32 as u64, 15)?;
            let mut word = FULL;
            if x[3] != 0 {
                let entries = count(x[2] as u32 as u64, 16)?;
                if entries > 0 {
                    let mut raw = [0u8; 64];
                    call.read_into(x[3], &mut raw[..entries * 4])?;
                    for (i, chunk) in raw[..entries * 4].chunks_exact(4).enumerate() {
                        let rate = u32::from_le_bytes(chunk.try_into().unwrap());
                        if rate > 11 {
                            return Err(fault(("invalid NVN shading rate", rate)));
                        }
                        word = (word & !(15 << (4 * i))) | (u64::from(rate) << (4 * i));
                    }
                }
            }
            Ok((index, word))
        }
    }
}
pub(in crate::graphics::guest_commands) use shading_rate::RateImage;

pub(super) struct Targets {
    pub colors: Box<[Option<TextureBinding>]>,
    pub depth: Option<TextureBinding>,
    pub native: OnceLock<Arc<super::attachments::Attachments>>,
}

#[derive(Clone, Copy, Default, Eq, Hash, PartialEq)]
pub(super) struct Stream {
    pub stride: u32,
    pub divisor: u32,
}

/// Both NVN render-enable setters replace this one piece of queue state.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum RenderMode {
    Enabled,
    Disabled,
    Conditional(Condition),
}

#[derive(Clone, Default)]
pub(super) struct Graphics {
    pub targets: Option<Arc<Targets>>,
    pub viewport: Option<[f32; 4]>,
    pub scissor: Option<[i32; 4]>,
    pub depth_range: Option<[f32; 2]>,
    pub depth_bounds: Option<Option<[u32; 2]>>,
    pub rate_image: Option<Option<RateImage>>,
    pub rate_viewport: Option<bool>,
    pub palettes: [Option<u64>; 16],
    pub render_mode: Option<RenderMode>,
    pub raster_discard: Option<bool>,
    pub depth_clamp: Option<bool>,
    pub restart: Option<Option<u32>>,
    pub geometry_mode: Option<u32>,
    pub blend: [Option<u64>; 8],
    pub color: Option<u32>,
    pub channel_mask: Option<u32>,
    pub polygon: Option<u32>,
    pub depth: Option<u64>,
    pub alpha_to_coverage: Option<bool>,
    pub blend_color: Option<[f32; 4]>,
    pub sample_mask: Option<u32>,
    pub stencil: [[Option<u32>; 3]; 2],
    pub alpha_ref: Option<f32>,
    pub line_width: Option<f32>,
    pub point_size: Option<f32>,
    pub patch_size: Option<u32>,
    pub depth_bias: Option<[f32; 3]>,
    pub attributes: Option<[u32; 16]>,
    pub streams: Option<[Stream; 16]>,
    pub vertices: [Option<Range>; 16],
}

pub(super) fn words(call: &Call<'_>, address: u64) -> Result<[u32; 4], BootFault> {
    let bytes: [u8; 16] = call.read_array(address)?;
    Ok(std::array::from_fn(|i| {
        u32::from_le_bytes(bytes[i * 4..i * 4 + 4].try_into().unwrap())
    }))
}

pub(super) fn floats(call: &Call<'_>, address: u64) -> Result<[f32; 4], BootFault> {
    Ok(words(call, address)?.map(f32::from_bits))
}
