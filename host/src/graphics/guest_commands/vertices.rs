//! Vertex formats and stream layouts use the NVN vertex ABI, which differs
//! from texture conversion for RGB and scaled integer formats.
use super::{
    BootFault, fault,
    graphics::{GraphicsRead, Stream},
};
use crate::graphics::guest_shaders::GraphicsInterface;
use crate::graphics::native_backend::Preparation as Device;
use nvn::{PhysicalSlice, abi as vk};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct Vertices {
    pub bindings: Vec<vk::VertexInputBindingDescription>,
    pub attributes: Vec<vk::VertexInputAttributeDescription>,
    pub divisors: Vec<u32>,
}

impl Vertices {
    pub fn new(
        graphics: &dyn GraphicsRead,
        interface: &mut GraphicsInterface,
    ) -> Result<Self, BootFault> {
        Self::decode(
            graphics.attributes().unwrap_or_default(),
            graphics.streams().unwrap_or_default(),
            interface,
        )
    }

    pub(super) fn decode(
        attributes: [u32; 16],
        streams: [Stream; 16],
        interface: &mut GraphicsInterface,
    ) -> Result<Self, BootFault> {
        let mut out = Self {
            bindings: Vec::new(),
            attributes: Vec::new(),
            divisors: Vec::new(),
        };
        let mut bound = 0u16;
        for (location, packed) in attributes.into_iter().enumerate() {
            let format = packed & 255;
            if format == 0 {
                continue;
            }
            let format = vertex_format(format)?;
            let binding = packed >> 27;
            let stream = streams
                .get(binding as usize)
                .ok_or_else(|| fault(("invalid NVN vertex stream", binding)))?;
            if bound & (1 << binding) == 0 {
                bound |= 1 << binding;
                out.bindings.push(
                    vk::VertexInputBindingDescription::default()
                        .binding(binding)
                        .stride(stream.stride)
                        .input_rate(if stream.divisor == 0 {
                            vk::VertexInputRate::VERTEX
                        } else {
                            vk::VertexInputRate::INSTANCE
                        }),
                );
                out.divisors.push(stream.divisor.max(1));
            }
            out.attributes.push(
                vk::VertexInputAttributeDescription::default()
                    .location(location as u32)
                    .binding(binding)
                    .format(format)
                    .offset(packed >> 8 & 0x7ffff),
            );
            interface.attribute(location as u32, format);
        }
        Ok(out)
    }

    pub fn resolve(
        &self,
        graphics: &dyn GraphicsRead,
        device: &nvn::Preparation,
    ) -> Result<Arc<[(u32, PhysicalSlice)]>, BootFault> {
        self.bindings
            .iter()
            .map(|desc| {
                let slot = desc.binding;
                let range = graphics
                    .vertex(slot as usize)
                    .filter(|range| range.size != 0)
                    .ok_or_else(|| fault(("missing NVN vertex input stream", slot)))?;
                Ok((
                    slot,
                    device.binding(range.address, range.size).map_err(fault)?,
                ))
            })
            .collect::<Result<Vec<_>, _>>()
            .map(Into::into)
    }
}

pub(in crate::graphics) fn vertex_format(format: u32) -> Result<vk::Format, BootFault> {
    use vk::Format as F;
    Ok(match format {
        0x01..=0x18 | 0x25..=0x30 | 0x3d..=0x3f | 0x69..=0x6a | 0x9a => {
            nvn::guest_layout::format_info(format)
                .map_err(fault)?
                .format
        }
        0x19 => F::R8G8B8_UNORM,
        0x1a => F::R8G8B8_SNORM,
        0x1b => F::R8G8B8_UINT,
        0x1c => F::R8G8B8_SINT,
        0x1d => F::R16G16B16_SFLOAT,
        0x1e => F::R16G16B16_UNORM,
        0x1f => F::R16G16B16_SNORM,
        0x20 => F::R16G16B16_UINT,
        0x21 => F::R16G16B16_SINT,
        0x22 => F::R32G32B32_SFLOAT,
        0x23 => F::R32G32B32_UINT,
        0x24 => F::R32G32B32_SINT,
        0x51 => F::R8_USCALED,
        0x52 => F::R8_SSCALED,
        0x53 => F::R16_USCALED,
        0x54 => F::R16_SSCALED,
        0x57 => F::R8G8_USCALED,
        0x58 => F::R8G8_SSCALED,
        0x59 => F::R16G16_USCALED,
        0x5a => F::R16G16_SSCALED,
        0x5d => F::R8G8B8_USCALED,
        0x5e => F::R8G8B8_SSCALED,
        0x5f => F::R16G16B16_USCALED,
        0x60 => F::R16G16B16_SSCALED,
        0x63 => F::R8G8B8A8_USCALED,
        0x64 => F::R8G8B8A8_SSCALED,
        0x65 => F::R16G16B16A16_USCALED,
        0x66 => F::R16G16B16A16_SSCALED,
        0x6b => F::A2B10G10R10_USCALED_PACK32,
        0x6c => F::A2B10G10R10_SSCALED_PACK32,
        _ => return Err(fault(("unsupported NVN vertex format", format))),
    })
}
