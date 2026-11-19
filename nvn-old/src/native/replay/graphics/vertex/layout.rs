//! Vertex fetch declarations do not require reading or uploading vertex bytes.
use super::*;

pub(in crate::native::replay::graphics) struct Layout {
    pub bindings: Vec<v::VertexInputBindingDescription>,
    pub attributes: Vec<v::VertexInputAttributeDescription>,
}

impl Layout {
    pub fn new(state: &Snapshot, inputs: &shader::Locations) -> Result<Self, Error> {
        let mut out = Self {
            bindings: Vec::new(),
            attributes: Vec::new(),
        };
        for location in 0..32 {
            if inputs.mask & (1 << location) == 0 {
                continue;
            }
            let attribute = state.attributes.get(location).copied().unwrap_or_default();
            let nvn = attribute & 0xff;
            if nvn == 0 {
                let format = match inputs.slots[location].scalar {
                    ScalarType::Float => v::Format::R32_SFLOAT,
                    ScalarType::Uint => v::Format::R32_UINT,
                    ScalarType::Sint => v::Format::R32_SINT,
                };
                out.attributes.push(
                    v::VertexInputAttributeDescription::default()
                        .location(location as u32)
                        .binding(16)
                        .format(format),
                );
                if !out.bindings.iter().any(|b| b.binding == 16) {
                    out.bindings.push(
                        v::VertexInputBindingDescription::default()
                            .binding(16)
                            .stride(0)
                            .input_rate(v::VertexInputRate::VERTEX),
                    );
                }
                continue;
            }
            let stream = (attribute >> 27) as usize;
            let config = state.streams.get(stream).ok_or(Error::Argument)?;
            if config.divisor > 1 {
                return Err(Error::Unsupported(
                    "NVN vertex stream divisor greater than one".into(),
                ));
            }
            out.attributes.push(
                v::VertexInputAttributeDescription::default()
                    .location(location as u32)
                    .binding(stream as u32)
                    .format(format(nvn)?.0)
                    .offset((attribute >> 8) & 0x7ffff),
            );
            if !out.bindings.iter().any(|b| b.binding == stream as u32) {
                out.bindings.push(
                    v::VertexInputBindingDescription::default()
                        .binding(stream as u32)
                        .stride(config.stride)
                        .input_rate(if config.divisor == 0 {
                            v::VertexInputRate::VERTEX
                        } else {
                            v::VertexInputRate::INSTANCE
                        }),
                );
            }
        }
        Ok(out)
    }
}
