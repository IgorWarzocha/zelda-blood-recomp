//! Typed image clear; attachment position and ambient raster state do not apply.
use super::{BootFault, Call, fault, graphics::words};
use crate::graphics::guest_memory::{aliases, ClearRegion, TextureBinding, TextureObjects, TextureUsage};
use nvn::Preparation as Device;
use nvn::{
    TextureViewInfo, abi as vk,
    direct::DirectRecorder,
    guest_layout::{FormatInfo, format_info},
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Number {
    Float,
    Sint,
    Uint,
}

impl Number {
    pub(super) fn color(self, words: [u32; 4]) -> vk::ClearColorValue {
        match self {
            Self::Float => vk::ClearColorValue {
                float32: words.map(f32::from_bits),
            },
            Self::Sint => vk::ClearColorValue {
                int32: words.map(|word| word as i32),
            },
            Self::Uint => vk::ClearColorValue { uint32: words },
        }
    }
}

pub(super) fn plain_color_mask(format: u32) -> Option<u32> {
    match format {
        0x01..=0x0c => Some(1),
        0x0d..=0x18 => Some(3),
        _ => None,
    }
}

pub(super) struct ClearTexture {
    texture: TextureBinding,
    view: TextureViewInfo,
    rectangle: ClearRegion,
    value: Option<vk::ClearValue>,
    transfer: bool,
}

impl ClearTexture {
    pub fn decode(
        textures: &TextureObjects,
        call: &Call<'_>,
        name: &str,
    ) -> Result<Self, BootFault> {
        let x = call.cpu.x;
        let texture = textures.texture(x[1], x[2])?;
        let view = texture.view_info(TextureUsage::Attachment)?;
        let rectangle = texture.clear_region(&call.read_array(x[3])?, view.aspects)?;
        let info = format_info(rectangle.format).map_err(fault)?;
        let mask = x[5] as u32;
        if mask & !15 != 0 {
            return Err(fault(("invalid NVN texture clear component mask", mask)));
        }
        let number = match name {
            "nvnCommandBufferClearTexturei" => Number::Sint,
            "nvnCommandBufferClearTextureui" => Number::Uint,
            _ => Number::Float,
        };
        let value = value(info, rectangle.format, number, words(call, x[4])?, mask)?;
        let transfer = rectangle.whole
            && texture.desc.samples <= 1
            && format_info(texture.desc.format).map_err(fault)?.format == info.format;
        Ok(Self {
            texture,
            view,
            rectangle,
            value,
            transfer,
        })
    }

    pub fn encode(
        &self,
        device: &Device,
        aliases: &aliases::Registry,
        recorder: &mut DirectRecorder<'_>,
    ) -> Result<(), BootFault> {
        let Some(value) = self.value else {
            return Ok(());
        };
        let surface = self.texture.surface_prepared(device)?;
        aliases.prepare_image_use(
            recorder,
            &surface,
            self.transfer
                && self.rectangle.whole
                && self.texture.desc.level_count() == 1
                && self.texture.layout.layers == 1,
        )?;
        let r = self.rectangle.native;
        let layers = self.rectangle.layers.clone();
        let volume = self.texture.desc.target == 2;
        if self.transfer {
            if volume {
                recorder.clear_texture(&surface, r, value).map_err(fault)?;
            } else {
                for layer in layers {
                    recorder
                        .clear_texture(&surface, nvn::TextureRegion { layer, ..r }, value)
                        .map_err(fault)?;
                }
            }
            aliases.note_image_write(&surface);
            return Ok(());
        }
        let layer_count = u32::try_from(layers.len()).map_err(fault)?;
        let mut view = self.view.clone();
        view.levels = r.level..r.level + 1;
        view.layers = layers;
        view.kind = match (matches!(self.texture.desc.target, 0 | 3), layer_count == 1) {
            (true, true) => vk::ImageViewType::TYPE_1D,
            (true, false) => vk::ImageViewType::TYPE_1D_ARRAY,
            (false, true) => vk::ImageViewType::TYPE_2D,
            (false, false) => vk::ImageViewType::TYPE_2D_ARRAY,
        };
        let view = device.texture_view(&surface, view).map_err(fault)?;
        let [bw, bh] = view.compressed_attachment_scale().unwrap_or([1, 1]);
        let area = vk::Rect2D {
            offset: vk::Offset2D {
                x: (r.offset[0] / bw) as i32,
                y: (r.offset[1] / bh) as i32,
            },
            extent: vk::Extent2D {
                width: r.extent[0].div_ceil(bw),
                height: r.extent[1].div_ceil(bh),
            },
        };
        recorder
            .clear_attachment(&view, area, layer_count, r.aspects, value)
            .map_err(fault)?;
        aliases.note_image_write(&surface);
        Ok(())
    }
}

fn value(
    info: FormatInfo,
    format: u32,
    supplied: Number,
    mut words: [u32; 4],
    mask: u32,
) -> Result<Option<vk::ClearValue>, BootFault> {
    let required = if info.depth || info.stencil {
        if info.depth && info.stencil { 3 } else { 1 }
    } else {
        plain_color_mask(format).unwrap_or_else(|| match format {
            0x19..=0x24 | 0x37 | 0x3c | 0x3f..=0x40 | 0x6d..=0x78 | 0x95 => 7,
            _ => 15,
        })
    };
    if mask & required == 0 {
        return Ok(None);
    }
    if mask & required != required {
        return Err(fault((
            "NVN texture clear requires a masked native write",
            format,
            mask,
        )));
    }
    if info.depth || info.stencil {
        let depth = if info.depth {
            let depth = f32::from_bits(words[0]);
            if (supplied != Number::Float && words[0] != 0) || !(0. ..=1.).contains(&depth) {
                return Err(fault(("invalid NVN texture clear depth", words[0])));
            }
            depth
        } else {
            0.
        };
        return Ok(Some(vk::ClearValue {
            depth_stencil: vk::ClearDepthStencilValue {
                depth,
                stencil: words[usize::from(info.depth)],
            },
        }));
    }
    if info.block.width != 1 || info.block.height != 1 {
        return Err(fault((
            "NVN cannot clear compressed native image as texels",
            format,
        )));
    }
    let number = native_number(info.format);
    // The SDK uses float ClearTexture for integer zero clears too. Zero's
    // representation agrees; a nonzero value of the wrong kind does not.
    if number != supplied
        && words
            .iter()
            .enumerate()
            .any(|(i, &word)| required & (1 << i) != 0 && word != 0)
    {
        return Err(fault((
            "NVN texture clear type does not match format",
            format,
        )));
    }
    if info.swizzle[0] == vk::ComponentSwizzle::B {
        words.swap(0, 2);
    }
    if info.expand_rgb {
        words[3] = if number == Number::Float {
            1.0f32.to_bits()
        } else {
            1
        };
    }
    let color = number.color(words);
    Ok(Some(vk::ClearValue { color }))
}

pub(super) fn native_number(format: vk::Format) -> Number {
    use vk::Format as F;
    match format {
        F::R8_UINT
        | F::R8G8_UINT
        | F::R8G8B8A8_UINT
        | F::R16_UINT
        | F::R16G16_UINT
        | F::R16G16B16A16_UINT
        | F::R32_UINT
        | F::R32G32_UINT
        | F::R32G32B32A32_UINT
        | F::A2B10G10R10_UINT_PACK32 => Number::Uint,
        F::R8_SINT
        | F::R8G8_SINT
        | F::R8G8B8A8_SINT
        | F::R16_SINT
        | F::R16G16_SINT
        | F::R16G16B16A16_SINT
        | F::R32_SINT
        | F::R32G32_SINT
        | F::R32G32B32A32_SINT
        | F::A2B10G10R10_SINT_PACK32 => Number::Sint,
        _ => Number::Float,
    }
}
