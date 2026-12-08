//! Exact native attachment clears on the active NVN texture view.
use super::{
    BootFault, Call, count, fault,
    graphics::{GraphicsRead, words},
    raster,
    texture_clear::{Number, native_number, plain_color_mask},
};
use crate::graphics::{
    guest_memory::{TextureBinding, TextureUsage, aliases},
    native_backend::DeviceModes,
};
use nvn::{Preparation as Device, abi as vk, direct::DirectRecorder};

#[derive(Clone, Copy)]
pub(super) enum Clear {
    Color {
        slot: usize,
        write: u32,
        number: Number,
        value: vk::ClearColorValue,
    },
    DepthStencil {
        write_depth: bool,
        depth: f32,
        stencil_mask: u8,
        stencil: u32,
    },
}

impl Clear {
    pub(super) fn color_slot(raw: u64) -> Result<usize, BootFault> {
        count(raw, 7)
    }

    pub fn decode(call: &Call<'_>, name: &str) -> Result<Option<Self>, BootFault> {
        let x = call.cpu.x;
        Ok(Some(match name {
            "nvnCommandBufferClearColor"
            | "nvnCommandBufferClearColori"
            | "nvnCommandBufferClearColorui" => {
                let slot = Self::color_slot(x[1])?;
                let write = x[3] as u32;
                let values = words(call, x[2])?;
                let number = match name {
                    "nvnCommandBufferClearColori" => Number::Sint,
                    "nvnCommandBufferClearColorui" => Number::Uint,
                    _ => Number::Float,
                };
                Self::Color {
                    slot,
                    write,
                    number,
                    value: number.color(values),
                }
            }
            "nvnCommandBufferClearDepthStencil" => Self::DepthStencil {
                write_depth: x[1] as u8 != 0,
                depth: f32::from_bits(call.cpu.v[0] as u32),
                stencil_mask: x[3] as u8,
                stencil: x[2] as u32,
            },
            _ => return Ok(None),
        }))
    }

    pub fn record(
        self,
        graphics: &dyn GraphicsRead,
        modes: DeviceModes,
        device: &Device,
        aliases: &aliases::Registry,
        recorder: &mut DirectRecorder<'_>,
    ) -> Result<(), BootFault> {
        if graphics.render_disabled() {
            return Ok(());
        }
        let targets = || {
            graphics
                .targets()
                .ok_or_else(|| fault("NVN clear has no attachments in its resolved queue state"))
        };
        let (binding, aspects, value) = match self {
            Self::Color {
                slot,
                write,
                number,
                value,
            } => {
                let components = write & 0xf;
                if components == 0 {
                    return Ok(());
                }
                let Some(binding) = targets()?.colors.get(slot).and_then(Option::as_ref) else {
                    return Err(fault((
                        "NVN clear references an unbound color attachment",
                        slot,
                    )));
                };
                if components != 0xf {
                    return record_masked_color(
                        binding,
                        components,
                        (number, value),
                        graphics,
                        modes,
                        device,
                        aliases,
                        recorder,
                    );
                }
                (
                    binding,
                    vk::ImageAspectFlags::COLOR,
                    vk::ClearValue { color: value },
                )
            }
            Self::DepthStencil {
                write_depth,
                depth,
                stencil_mask,
                stencil,
            } => {
                if !write_depth && stencil_mask == 0 {
                    return Ok(());
                }
                let binding = targets()?.depth.as_ref().ok_or_else(|| {
                    fault("NVN clear references an unbound depth/stencil attachment")
                })?;
                if stencil_mask != 0 && stencil_mask != u8::MAX {
                    let Some(covered) = coverage(binding, graphics, modes, device)? else {
                        return Ok(());
                    };
                    let surf = covered.view.surface().clone();
                    let full_overwrite = write_depth
                        && !covered
                            .view
                            .info()
                            .aspects
                            .contains(vk::ImageAspectFlags::STENCIL)
                        && is_whole_clear(&covered, vk::ImageAspectFlags::DEPTH);
                    aliases.prepare_image_use(recorder, &surf, full_overwrite)?;
                    if write_depth {
                        clear_covered(
                            &covered,
                            vk::ImageAspectFlags::DEPTH,
                            vk::ClearValue {
                                depth_stencil: vk::ClearDepthStencilValue { depth, stencil },
                            },
                            recorder,
                        )?;
                    }
                    if covered
                        .view
                        .info()
                        .aspects
                        .contains(vk::ImageAspectFlags::STENCIL)
                    {
                        for view in layer_views(&covered.view, device)? {
                            recorder
                                .clear_stencil_masked(
                                    &view,
                                    covered.area,
                                    1,
                                    stencil,
                                    u32::from(stencil_mask),
                                )
                                .map_err(fault)?;
                        }
                    }
                    aliases.note_image_write(&surf);
                    return Ok(());
                }
                let mut aspects = vk::ImageAspectFlags::empty();
                if write_depth {
                    aspects |= vk::ImageAspectFlags::DEPTH;
                }
                if stencil_mask != 0 {
                    aspects |= vk::ImageAspectFlags::STENCIL;
                }
                (
                    binding,
                    aspects,
                    vk::ClearValue {
                        depth_stencil: vk::ClearDepthStencilValue { depth, stencil },
                    },
                )
            }
        };
        let Some(covered) = coverage(binding, graphics, modes, device)? else {
            return Ok(());
        };
        let surf = covered.view.surface().clone();
        let full_overwrite = is_whole_clear(&covered, aspects);
        aliases.prepare_image_use(recorder, &surf, full_overwrite)?;
        clear_covered(&covered, aspects, value, recorder)?;
        aliases.note_image_write(&surf);
        Ok(())
    }
}

struct Covered {
    view: nvn::TextureView,
    area: vk::Rect2D,
    extent: [u32; 2],
    layers: u32,
}

fn is_whole_clear(covered: &Covered, aspects: vk::ImageAspectFlags) -> bool {
    covered.area.offset.x == 0
        && covered.area.offset.y == 0
        && covered.area.extent.width == covered.extent[0]
        && covered.area.extent.height == covered.extent[1]
        && aspects.contains(covered.view.info().aspects)
}

fn coverage(
    binding: &TextureBinding,
    graphics: &dyn GraphicsRead,
    modes: DeviceModes,
    device: &Device,
) -> Result<Option<Covered>, BootFault> {
    let prepared = binding.prepare_view(TextureUsage::Attachment)?;
    let info = prepared.info();
    let layers = u32::try_from(info.layers.len()).map_err(fault)?;
    let area = raster::scissor(graphics, prepared.extent, modes.upper_left)?;
    if area.extent.width == 0 || area.extent.height == 0 {
        return Ok(None);
    }
    Ok(Some(Covered {
        view: prepared.realize_prepared(device)?,
        area,
        extent: prepared.extent,
        layers,
    }))
}

fn record_masked_color(
    binding: &TextureBinding,
    mask: u32,
    (number, value): (Number, vk::ClearColorValue),
    graphics: &dyn GraphicsRead,
    modes: DeviceModes,
    device: &Device,
    aliases: &aliases::Registry,
    recorder: &mut DirectRecorder<'_>,
) -> Result<(), BootFault> {
    let Some(covered) = coverage(binding, graphics, modes, device)? else {
        return Ok(());
    };
    let surf = covered.view.surface().clone();
    aliases.prepare_image_use(recorder, &surf, false)?;
    let complete = complete_color_mask(binding, &covered.view, mask, number, value);
    if complete {
        clear_covered(
            &covered,
            vk::ImageAspectFlags::COLOR,
            vk::ClearValue { color: value },
            recorder,
        )?;
    } else {
        for view in layer_views(&covered.view, device)? {
            recorder
                .clear_color_masked(&view, covered.area, 1, mask, value)
                .map_err(fault)?;
        }
    }
    aliases.note_image_write(&surf);
    if platform::frame_trace::event_enabled("nvn_masked_color_clear") {
        platform::frame_trace::event(
            "nvn_masked_color_clear",
            format_args!(
                "image={:x} guest_format={} view_format={} native_format={} mask={mask:#x} exact_overwrite={complete} area={:?} layers={}",
                covered.view.surface().identity(),
                binding.desc.format,
                binding.view_format(),
                covered.view.info().format.as_raw(),
                covered.area,
                covered.layers,
            ),
        );
    }
    Ok(())
}

fn complete_color_mask(
    binding: &TextureBinding,
    view: &nvn::TextureView,
    mask: u32,
    number: Number,
    value: vk::ClearColorValue,
) -> bool {
    let Some(present) = plain_color_mask(binding.desc.format) else {
        return false;
    };
    if mask & present != present
        || binding.view_format() != binding.desc.format
        || !view.is_identity_color_attachment()
    {
        return false;
    }
    let words = unsafe { value.uint32 };
    let words = &words[..present.count_ones() as usize];
    let format = view.info().format;
    if native_number(format) != number && words.iter().any(|&word| word != 0) {
        return false;
    }
    // The draw and clear must agree after format conversion, not just on
    // which channels exist. Do not substitute for an inexact or exceptional
    // value that could be rounded or handled differently by the export.
    use vk::Format as F;
    words.iter().copied().all(|word| match format {
        F::R8_UINT | F::R8G8_UINT => u8::try_from(word).is_ok(),
        F::R16_UINT | F::R16G16_UINT => u16::try_from(word).is_ok(),
        F::R8_SINT | F::R8G8_SINT => i8::try_from(word as i32).is_ok(),
        F::R16_SINT | F::R16G16_SINT => i16::try_from(word as i32).is_ok(),
        F::R32_UINT | F::R32G32_UINT | F::R32_SINT | F::R32G32_SINT => true,
        F::R32_SFLOAT | F::R32G32_SFLOAT => word == 0 || f32::from_bits(word).is_normal(),
        F::R16_SFLOAT | F::R16G16_SFLOAT => {
            // Binary16 normal exponent range in binary32, with no truncated
            // mantissa bits. Neither path needs to round a retained value.
            word == 0 || (113..=142).contains(&((word >> 23) & 255)) && word & 0x1fff == 0
        }
        F::R8_UNORM
        | F::R8G8_UNORM
        | F::R16_UNORM
        | F::R16G16_UNORM
        | F::R8_SNORM
        | F::R8G8_SNORM
        | F::R16_SNORM
        | F::R16G16_SNORM => word == 0 || word == 1.0f32.to_bits(),
        _ => false,
    })
}

/// One draw writes only the first layer of a layered attachment. Return a
/// single-layer view for every layer the attachment clear would have covered.
fn layer_views(
    full: &nvn::TextureView,
    device: &Device,
) -> Result<Vec<nvn::TextureView>, BootFault> {
    let info = full.info();
    if info.layers.len() <= 1 {
        return Ok(vec![full.clone()]);
    }
    let surface = full.surface().clone();
    let mut views = Vec::with_capacity(info.layers.len());
    for layer in info.layers.clone() {
        let mut one = info.clone();
        one.layers = layer..layer + 1;
        one.kind = match one.kind {
            vk::ImageViewType::TYPE_1D_ARRAY => vk::ImageViewType::TYPE_1D,
            vk::ImageViewType::TYPE_2D_ARRAY
            | vk::ImageViewType::CUBE
            | vk::ImageViewType::CUBE_ARRAY => vk::ImageViewType::TYPE_2D,
            kind => kind,
        };
        views.push(device.texture_view(&surface, one).map_err(fault)?);
    }
    Ok(views)
}

fn clear_covered(
    covered: &Covered,
    aspects: vk::ImageAspectFlags,
    value: vk::ClearValue,
    recorder: &mut DirectRecorder<'_>,
) -> Result<(), BootFault> {
    recorder
        .clear_attachment(&covered.view, covered.area, covered.layers, aspects, value)
        .map_err(fault)
}
