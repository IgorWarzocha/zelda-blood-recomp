//! Exact native attachment clears on the active NVN texture view.
use super::{
    BootFault, Call, count, fault,
    graphics::{Graphics, words},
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
    pub fn decode(call: &Call<'_>, name: &str) -> Result<Option<Self>, BootFault> {
        let x = call.cpu.x;
        Ok(Some(match name {
            "nvnCommandBufferClearColor"
            | "nvnCommandBufferClearColori"
            | "nvnCommandBufferClearColorui" => {
                let slot = count(x[1], 7)?;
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
        graphics: &Graphics,
        modes: DeviceModes,
        device: &mut Device,
        recording: &mut Recording,
    ) -> Result<(), BootFault> {
        if graphics.render_enable == Some(false) {
            return Ok(());
        }
        let targets = || {
            graphics
                .targets
                .as_ref()
                .ok_or_else(|| fault("NVN clear has no attachments in its resolved queue state"))
        };
        let (binding, aspects, value) = match self {
            Self::Color { slot, write, value } => {
                if write == 0 {
                    return Ok(());
                }
                if write != 15 {
                    return Err(fault(
                        "component-masked NVN color clear requires a native masked clear pipeline",
                    ));
                }
                let Some(binding) = targets()?.colors.get(slot).and_then(Option::as_ref) else {
                    return Err(fault((
                        "NVN clear references an unbound color attachment",
                        slot,
                    )));
                };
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
                if stencil_mask != 0 && stencil_mask != u8::MAX {
                    return Err(fault(
                        "bit-masked NVN stencil clear requires a native masked clear pipeline",
                    ));
                }
                let binding = targets()?.depth.as_ref().ok_or_else(|| {
                    fault("NVN clear references an unbound depth/stencil attachment")
                })?;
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
        record_target(binding, aspects, value, graphics, modes, device, recording)
    }
}

fn record_target(
    binding: &TextureBinding,
    aspects: vk::ImageAspectFlags,
    value: vk::ClearValue,
    graphics: &Graphics,
    modes: DeviceModes,
    device: &mut Device,
    recording: &mut Recording,
) -> Result<(), BootFault> {
    let prepared = binding.prepare_view(TextureUsage::Attachment)?;
    let info = prepared.info();
    let layer_count = u32::try_from(info.layers.len()).map_err(fault)?;
    let level = info.levels.start;
    let mip = |n: u32| n.checked_shr(level).unwrap_or(0).max(1);
    let area = raster::scissor(
        graphics,
        [mip(binding.desc.width), mip(binding.desc.height)],
        modes.upper_left,
    )?;
    if area.extent.width == 0 || area.extent.height == 0 {
        return Ok(());
    }
    let view = prepared.realize_prepared(device)?;
    device
        .record(recording, |record| {
            record.clear_attachment(&view, area, layer_count, aspects, value)
        })
        .map_err(fault)
}
