//! Exact native attachment clears on the active NVN texture view.
use super::{
    BootFault, Call, count, fault,
    graphics::{GraphicsRead, words},
    raster,
};
use crate::graphics::{
    guest_memory::{TextureBinding, TextureUsage},
    native_backend::{DeviceModes, Preparation as Device},
};
use nvn::{Recording, abi as vk};

#[derive(Clone, Copy)]
pub(super) enum Clear {
    Color {
        slot: usize,
        write: u32,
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
                let value = match name {
                    "nvnCommandBufferClearColori" => vk::ClearColorValue {
                        int32: values.map(|x| x as i32),
                    },
                    "nvnCommandBufferClearColorui" => vk::ClearColorValue { uint32: values },
                    _ => vk::ClearColorValue {
                        float32: values.map(f32::from_bits),
                    },
                };
                Self::Color { slot, write, value }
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
        device: &mut Device,
        recording: &mut Recording,
    ) -> Result<(), BootFault> {
        if graphics.render_enable() == Some(false) {
            return Ok(());
        }
        let targets = || {
            graphics
                .targets()
                .ok_or_else(|| fault("NVN clear has no attachments in its resolved queue state"))
        };
        let (binding, aspects, value) = match self {
            Self::Color { slot, write, value } => {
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
                        binding, components, value, graphics, modes, device, recording,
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
                    if write_depth {
                        clear_covered(
                            &covered,
                            vk::ImageAspectFlags::DEPTH,
                            vk::ClearValue {
                                depth_stencil: vk::ClearDepthStencilValue { depth, stencil },
                            },
                            device,
                            recording,
                        )?;
                    }
                    if covered
                        .view
                        .info()
                        .aspects
                        .contains(vk::ImageAspectFlags::STENCIL)
                    {
                        let Some(layers) = layer_views(binding, graphics, modes, device)? else {
                            return Ok(());
                        };
                        for (view, area) in layers {
                            device
                                .record(recording, |record| {
                                    record.clear_stencil_masked(
                                        &view,
                                        area,
                                        1,
                                        stencil,
                                        u32::from(stencil_mask),
                                    )
                                })
                                .map_err(fault)?;
                        }
                    }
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
        clear_covered(&covered, aspects, value, device, recording)
    }
}

struct Covered {
    view: nvn::TextureView,
    area: vk::Rect2D,
    layers: u32,
}

fn coverage(
    binding: &TextureBinding,
    graphics: &dyn GraphicsRead,
    modes: DeviceModes,
    device: &mut Device,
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
        layers,
    }))
}

fn record_masked_color(
    binding: &TextureBinding,
    mask: u32,
    value: vk::ClearColorValue,
    graphics: &dyn GraphicsRead,
    modes: DeviceModes,
    device: &mut Device,
    recording: &mut Recording,
) -> Result<(), BootFault> {
    let Some(layers) = layer_views(binding, graphics, modes, device)? else {
        return Ok(());
    };
    for (view, area) in layers {
        device
            .record(recording, |record| {
                record.clear_color_masked(&view, area, 1, mask, value)
            })
            .map_err(fault)?;
    }
    Ok(())
}

/// One draw writes only the first layer of a layered attachment. Return a
/// single-layer view for every layer the attachment clear would have covered.
fn layer_views(
    binding: &TextureBinding,
    graphics: &dyn GraphicsRead,
    modes: DeviceModes,
    device: &mut Device,
) -> Result<Option<Vec<(nvn::TextureView, vk::Rect2D)>>, BootFault> {
    let prepared = binding.prepare_view(TextureUsage::Attachment)?;
    let info = prepared.info().clone();
    let area = raster::scissor(graphics, prepared.extent, modes.upper_left)?;
    if area.extent.width == 0 || area.extent.height == 0 {
        return Ok(None);
    }
    let full = prepared.realize_prepared(device)?;
    if info.layers.len() <= 1 {
        return Ok(Some(vec![(full, area)]));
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
        views.push((device.texture_view(&surface, one).map_err(fault)?, area));
    }
    Ok(Some(views))
}

fn clear_covered(
    covered: &Covered,
    aspects: vk::ImageAspectFlags,
    value: vk::ClearValue,
    device: &mut Device,
    recording: &mut Recording,
) -> Result<(), BootFault> {
    device
        .record(recording, |record| {
            record.clear_attachment(&covered.view, covered.area, covered.layers, aspects, value)
        })
        .map_err(fault)
}
