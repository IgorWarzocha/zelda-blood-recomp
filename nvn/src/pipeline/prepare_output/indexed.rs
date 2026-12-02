//! Legal witnesses for RADV's dynamic VS prolog on one shared vertex stream.

use crate::{
    Error, IndexedOutput, PhysicalSlice, Preparation, VertexInput,
    allocation::{Buffer, Span},
};
use ash::vk;
use std::sync::Arc;

#[derive(Clone, Eq, Hash, PartialEq)]
pub(super) struct Part {
    pub library: vk::Pipeline,
    pub formats: Arc<[(u32, vk::Format)]>,
    pub misaligned: u32,
}

pub(super) struct Witness {
    pub input: Arc<VertexInput>,
    pub index: (PhysicalSlice, vk::IndexType),
    pub formats: Arc<[(u32, vk::Format)]>,
    pub vertices: Vec<(u32, Arc<[(u32, PhysicalSlice)]>)>,
}

impl Witness {
    pub fn new(
        device: &Preparation,
        scratch: &mut Option<Arc<Buffer>>,
        fetch: &IndexedOutput<'_>,
    ) -> Result<Self, Error> {
        let binding = fetch.binding;
        let bytes_per_index = match fetch.index_type {
            vk::IndexType::UINT8_EXT if device.caps().index8 => 1,
            vk::IndexType::UINT16 => 2,
            vk::IndexType::UINT32 => 4,
            _ => return Err(Error::Invalid("unsupported authored index format")),
        };
        if !device.caps().dynamic_vertex_input
            || binding.binding != 0
            || binding.input_rate != vk::VertexInputRate::VERTEX
            || fetch.attributes.is_empty()
        {
            return Err(Error::Invalid("unsupported authored indexed fetch"));
        }
        let mut previous = None;
        let mut period = 1;
        let mut attributes = Vec::with_capacity(fetch.attributes.len());
        for attr in fetch.attributes {
            let (format_mask, component_mask, width) = alignment(attr.format)?;
            if attr.binding != 0
                || attr.location >= 32
                || previous.is_some_and(|prev| attr.location <= prev)
                || u64::from(attr.offset) + width > u64::from(binding.stride)
            {
                return Err(Error::Invalid("unsupported authored indexed attribute"));
            }
            previous = Some(attr.location);
            period = period.max((format_mask | component_mask) + 1);
            attributes.push((attr, format_mask, component_mask));
        }
        let period = period.next_power_of_two();
        let input = VertexInput::new(device, &[binding], fetch.attributes)?;
        let indices_at =
            (3 * u64::from(device.caps().limits.max_vertex_input_binding_stride) + 15) & !7;
        let scratch = match scratch {
            Some(buffer) => buffer,
            slot => slot.insert(Buffer::new(device.context(), indices_at + 12, false)?),
        };
        let span = |offset, len| {
            PhysicalSlice::private(
                Span {
                    buffer: scratch.clone(),
                    offset,
                    len,
                },
                false,
            )
        };
        let mut vertices = Vec::<(u32, Arc<[(u32, PhysicalSlice)]>)>::new();
        for residue in 0..period {
            let mut misaligned = 0;
            if !attributes
                .iter()
                .all(|&(attr, format_mask, component_mask)| {
                    let bits = (residue + u64::from(attr.offset)) | u64::from(binding.stride);
                    if bits & component_mask != 0 {
                        return false;
                    }
                    if bits & format_mask != 0 {
                        misaligned |= 1 << attr.location;
                    }
                    true
                })
                || vertices.iter().any(|(old, _)| *old == misaligned)
            {
                continue;
            }
            let offset = residue.wrapping_sub(scratch.address) & (period - 1);
            let fetch = span(offset, 3 * u64::from(binding.stride));
            vertices.push((misaligned, Arc::from([(0, fetch)])));
        }
        if vertices.is_empty() {
            return Err(Error::Invalid("no legal authored vertex base alignment"));
        }
        Ok(Self {
            input: Arc::new(input),
            index: (span(indices_at, 3 * bytes_per_index), fetch.index_type),
            formats: fetch
                .attributes
                .iter()
                .map(|attr| (attr.location, attr.format))
                .collect(),
            vertices,
        })
    }
}

fn alignment(format: vk::Format) -> Result<(u64, u64, u64), Error> {
    // Plain 8/16/32-bit scalar formats only. Packed formats need the Vulkan
    // packed-element alignment rule and their exact RADV table classification.
    let component = match format.as_raw() {
        9..=50 => 1,
        70..=97 => 2,
        98..=109 => 4,
        _ => {
            return Err(Error::Invalid(
                "unqualified authored vertex format alignment",
            ));
        }
    };
    let width = native_vk::graphics::vertex_format_bytes(format)
        .ok_or(Error::Invalid("unknown authored vertex format width"))?;
    // RADV 26.3's CmdSetVertexInput and lookup_vs_prolog use these two
    // different masks. Core Vulkan requires component alignment (no
    // legacyVertexAttributes), leaving format-misaligned variants legal.
    let format_mask = if component >= 4 { 3 } else { width - 1 };
    Ok((format_mask, component - 1, width))
}
