//! NVN's fixed and dynamic graphics settings are command-list state, not
//! driver commands. Keep only each final override across list boundaries.
use super::{BootFault, Call, count, fault};
use crate::graphics::guest_memory::{TextureBinding, TextureObjects};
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
        pub(in crate::graphics::guest_commands) fn set_rate_image(
            &mut self,
            textures: &TextureObjects,
            call: &Call<'_>,
        ) -> Result<(), BootFault> {
            let x = &call.cpu.x;
            self.rate_image =
                Some(attachment(textures, x[1], x[2])?.map(|image| RateImage(Arc::new(image))));
            Ok(())
        }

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

impl RenderMode {
    pub fn condition(self) -> Option<Condition> {
        match self {
            Self::Conditional(test) => Some(test),
            Self::Enabled | Self::Disabled => None,
        }
    }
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

impl Graphics {
    pub fn covers(&self, patch: &Self) -> bool {
        if std::ptr::eq(self, patch) {
            return true;
        }
        let target = patch.targets.as_ref().is_none_or(|target| {
            self.targets
                .as_ref()
                .is_some_and(|old| Arc::ptr_eq(old, target))
        });
        macro_rules! field {
            ($($name:ident),*) => { $( (patch.$name.is_none() || patch.$name == self.$name) && )* true };
        }
        // Check high-churn state first so mismatched patches fail fast without
        // scanning rarely-used arrays like shading-rate palettes.
        target
            && field!(
                viewport,
                scissor,
                depth,
                polygon,
                color,
                channel_mask,
                render_mode,
                depth_range,
                depth_bias,
                blend_color,
                sample_mask,
                alpha_to_coverage,
                alpha_ref,
                raster_discard,
                depth_clamp,
                restart,
                depth_bounds,
                line_width,
                point_size,
                geometry_mode,
                patch_size,
                rate_image,
                rate_viewport,
                attributes,
                streams
            )
            && covered(&self.blend, &patch.blend)
            && covered(&self.vertices, &patch.vertices)
            && self
                .stencil
                .iter()
                .zip(&patch.stencil)
                .all(|(old, patch)| covered(old, patch))
            && covered(&self.palettes, &patch.palettes)
    }

    pub fn merge(&mut self, next: &Self) {
        macro_rules! options {
            ($($field:ident),* $(,)?) => {
                $(if let Some(value) = &next.$field { self.$field = Some(value.clone()); })*
            };
        }
        options!(
            targets,
            viewport,
            scissor,
            depth_range,
            depth_bounds,
            rate_image,
            rate_viewport,
            render_mode,
            raster_discard,
            depth_clamp,
            restart,
            geometry_mode,
            color,
            channel_mask,
            polygon,
            depth,
            alpha_to_coverage,
            blend_color,
            sample_mask,
            alpha_ref,
            line_width,
            point_size,
            patch_size,
            depth_bias,
            attributes,
            streams,
        );
        merge_slice(&mut self.blend, &next.blend);
        merge_slice(&mut self.palettes, &next.palettes);
        merge_slice(&mut self.vertices, &next.vertices);
        for (stencil, next) in self.stencil.iter_mut().zip(&next.stencil) {
            merge_slice(stencil, next);
        }
    }

    pub fn set_targets(
        &mut self,
        textures: &TextureObjects,
        call: &Call<'_>,
    ) -> Result<(), BootFault> {
        self.targets = Some(Arc::new(targets(textures, call)?));
        Ok(())
    }

    pub fn record_cow(
        graphics: &mut Arc<Self>,
        call: &Call<'_>,
        op: &str,
    ) -> Result<bool, BootFault> {
        let x = call.cpu.x;
        let float = |index: usize| f32::from_bits(call.cpu.v[index] as u32);
        macro_rules! set_eq {
            ($field:ident, $val:expr) => {{
                let val = Some($val);
                if graphics.$field != val {
                    Arc::make_mut(graphics).$field = val;
                }
            }};
        }
        macro_rules! set_f32_arr {
            ($field:ident, $val:expr) => {{
                let val = $val;
                let same = graphics
                    .$field
                    .is_some_and(|old| old.map(f32::to_bits) == val.map(f32::to_bits));
                if !same {
                    Arc::make_mut(graphics).$field = Some(val);
                }
            }};
        }
        macro_rules! set_f32 {
            ($field:ident, $val:expr) => {{
                let val = $val;
                let same = graphics
                    .$field
                    .is_some_and(|old| old.to_bits() == val.to_bits());
                if !same {
                    Arc::make_mut(graphics).$field = Some(val);
                }
            }};
        }
        match op {
            "BindBlendState" => {
                let blend = u64::from_le_bytes(call.read_array(x[1])?);
                let slot = (blend & 7) as usize;
                if graphics.blend[slot] != Some(blend) {
                    Arc::make_mut(graphics).blend[slot] = Some(blend);
                }
            }
            "BindDepthStencilState" => {
                set_eq!(depth, u64::from_le_bytes(call.read_array(x[1])?));
            }
            "BindColorState" => {
                set_eq!(color, u32::from_le_bytes(call.read_array(x[1])?));
            }
            "BindChannelMaskState" => {
                set_eq!(channel_mask, u32::from_le_bytes(call.read_array(x[1])?));
            }
            "BindPolygonState" => {
                set_eq!(polygon, u32::from_le_bytes(call.read_array(x[1])?));
            }
            "BindMultisampleState" => {
                let state: [u8; 10] = call.read_array(x[1])?;
                if state[1] > 1
                    || state[4] > 1
                    || state[5..].iter().any(|&b| b != 0)
                    || (state[2] != 0 && state[3] != 0)
                {
                    return Err(fault("unsupported NVN multisample coverage state"));
                }
                set_eq!(alpha_to_coverage, state[2] != 0);
            }
            "BindVertexBuffers" => {
                let first = count(x[1], 16)?;
                let n = count(x[2], 16 - first)?;
                if n != 0 {
                    let mut raw = [0u8; 16 * 16];
                    call.read_into(x[3], &mut raw[..n * 16])?;
                    let mut ranges = [Range::default(); 16];
                    for (dst, bytes) in ranges[..n].iter_mut().zip(raw[..n * 16].chunks_exact(16)) {
                        *dst = Range {
                            address: u64::from_le_bytes(bytes[..8].try_into().unwrap()),
                            size: u64::from_le_bytes(bytes[8..].try_into().unwrap()),
                        };
                    }
                    let same = graphics.vertices[first..first + n]
                        .iter()
                        .zip(&ranges[..n])
                        .all(|(old, &new)| *old == Some(new));
                    if !same {
                        let out = Arc::make_mut(graphics);
                        for (slot, &range) in
                            out.vertices[first..first + n].iter_mut().zip(&ranges[..n])
                        {
                            *slot = Some(range);
                        }
                    }
                }
            }
            "BindVertexAttribState" => {
                let mut attributes = [0; 16];
                let n = count(x[1], 16)?;
                if n != 0 {
                    let mut raw = [0u8; 64];
                    call.read_into(x[2], &mut raw[..n * 4])?;
                    for (word, bytes) in
                        attributes[..n].iter_mut().zip(raw[..n * 4].chunks_exact(4))
                    {
                        *word = u32::from_le_bytes(bytes.try_into().unwrap());
                    }
                }
                set_eq!(attributes, attributes);
            }
            "BindVertexStreamState" => {
                let mut streams = [Stream::default(); 16];
                let n = count(x[1], 16)?;
                if n != 0 {
                    let mut raw = [0u8; 128];
                    call.read_into(x[2], &mut raw[..n * 8])?;
                    for (stream, bytes) in streams[..n].iter_mut().zip(raw[..n * 8].chunks_exact(8))
                    {
                        *stream = Stream {
                            stride: u32::from_le_bytes(bytes[..4].try_into().unwrap()),
                            divisor: u32::from_le_bytes(bytes[4..].try_into().unwrap()),
                        };
                    }
                }
                set_eq!(streams, streams);
            }
            "SetViewport" => {
                set_f32_arr!(
                    viewport,
                    x[1..5]
                        .try_into()
                        .map(|a: [u64; 4]| a.map(|n| n as i32 as f32))
                        .unwrap()
                );
            }
            "SetViewports" => {
                if x[1] != 0 || x[2] != 1 {
                    return Err(fault("NVN multiple viewports require Vulkan multiViewport"));
                }
                set_f32_arr!(viewport, floats(call, x[3])?);
            }
            "SetScissors" => {
                if x[1] != 0 || x[2] != 1 {
                    return Err(fault("NVN multiple scissors require Vulkan multiViewport"));
                }
                set_eq!(scissor, words(call, x[3])?.map(|n| n as i32));
            }
            "SetDepthRange" => set_f32_arr!(depth_range, [float(0), float(1)]),
            "SetDepthRanges" => {
                if x[1] != 0 || x[2] != 1 {
                    return Err(fault(
                        "NVN multiple depth ranges require Vulkan multiViewport",
                    ));
                }
                let raw: [u8; 8] = call.read_array(x[3])?;
                set_f32_arr!(
                    depth_range,
                    [
                        f32::from_le_bytes(raw[..4].try_into().unwrap()),
                        f32::from_le_bytes(raw[4..].try_into().unwrap()),
                    ]
                );
            }
            "SetRenderEnableConditional" => {
                set_eq!(
                    render_mode,
                    RenderMode::Conditional(Condition::new(x[1] as u32, x[2])?)
                );
            }
            "ShadingRateImagePalette" => {
                let (index, word) = Self::decode_palette(call)?;
                if graphics.palettes[index] != Some(word) {
                    Arc::make_mut(graphics).palettes[index] = Some(word);
                }
            }
            "SetDepthBounds" => {
                let val = if x[1] as u8 != 0 {
                    let limits = [float(0), float(1)];
                    if !limits.iter().all(|x| (0.0..=1.0).contains(x)) {
                        return Err(fault("NVN depth bounds outside the enabled Vulkan range"));
                    }
                    Some(limits.map(f32::to_bits))
                } else {
                    None
                };
                set_eq!(depth_bounds, val);
            }
            "SetBlendColor" => set_f32_arr!(blend_color, floats(call, x[1])?),
            "SetAlphaRef" => set_f32!(alpha_ref, float(0)),
            "SetLineWidth" => set_f32!(line_width, positive(float(0))?),
            "SetPointSize" => set_f32!(point_size, positive(float(0))?),
            "SetPolygonOffsetClamp" => {
                set_f32_arr!(depth_bias, [float(1), float(2), float(0)]);
            }
            "SetStencilValueMask" | "SetStencilMask" | "SetStencilRef" => {
                let faces = count(x[1], 3)?;
                if faces == 0 {
                    return Err(fault("NVN stencil setter requires a face"));
                }
                let field = match op {
                    "SetStencilValueMask" => 0,
                    "SetStencilMask" => 1,
                    _ => 2,
                };
                let val = Some(x[2] as u32);
                let mut same = true;
                for face in 0..2 {
                    if faces & (1 << face) != 0 && graphics.stencil[face][field] != val {
                        same = false;
                        break;
                    }
                }
                if !same {
                    let out = Arc::make_mut(graphics);
                    for face in 0..2 {
                        if faces & (1 << face) != 0 {
                            out.stencil[face][field] = val;
                        }
                    }
                }
            }
            _ => return Ok(false),
        }
        Ok(true)
    }
}

fn covered<T: PartialEq>(old: &[Option<T>], patch: &[Option<T>]) -> bool {
    old.iter()
        .zip(patch)
        .all(|(old, patch)| patch.is_none() || old == patch)
}

fn targets(textures: &TextureObjects, call: &Call<'_>) -> Result<Targets, BootFault> {
    let x = call.cpu.x;
    let count = count(x[1], 8)?;
    let addresses = pointers(call, x[2], count)?;
    let views = pointers(call, x[3], count)?;
    let colors = addresses[..count]
        .iter()
        .zip(&views[..count])
        .map(|(&address, &view)| attachment(textures, address, view))
        .collect::<Result<_, _>>()?;
    let depth = attachment(textures, x[4], x[5])?;
    Ok(Targets {
        colors,
        depth,
        native: OnceLock::new(),
    })
}

fn attachment(
    textures: &TextureObjects,
    address: u64,
    view: u64,
) -> Result<Option<TextureBinding>, BootFault> {
    if address == 0 {
        Ok(None)
    } else {
        textures.texture(address, view).map(Some)
    }
}

fn pointers(call: &Call<'_>, address: u64, n: usize) -> Result<[u64; 8], BootFault> {
    let mut out = [0u64; 8];
    if address == 0 || n == 0 {
        return Ok(out);
    }
    let mut raw = [0u8; 64];
    call.read_into(address, &mut raw[..n * 8])?;
    for (slot, ptr) in out[..n].iter_mut().zip(raw[..n * 8].chunks_exact(8)) {
        *slot = u64::from_le_bytes(ptr.try_into().unwrap());
    }
    Ok(out)
}

fn merge_slice<T: Copy>(dst: &mut [Option<T>], src: &[Option<T>]) {
    for (dst, &src) in dst.iter_mut().zip(src) {
        if src.is_some() {
            *dst = src;
        }
    }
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

fn positive(value: f32) -> Result<f32, BootFault> {
    if value.is_finite() && value > 0. {
        Ok(value)
    } else {
        Err(fault("invalid NVN raster width"))
    }
}
