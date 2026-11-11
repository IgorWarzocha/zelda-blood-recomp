use super::super::Range;
use super::{Error, Executor, Runtime, state::Snapshot};
use shader::ScalarType;
use vk::graphics::{self as g, api as v};

pub(super) fn format(nvn: u32) -> Result<(v::Format, ScalarType), Error> {
    use v::Format as F;
    let format = match nvn {
        1 => F::R8_UNORM,
        2 => F::R8_SNORM,
        3 => F::R8_UINT,
        4 => F::R8_SINT,
        5 => F::R16_SFLOAT,
        6 => F::R16_UNORM,
        7 => F::R16_SNORM,
        8 => F::R16_UINT,
        9 => F::R16_SINT,
        10 => F::R32_SFLOAT,
        11 => F::R32_UINT,
        12 => F::R32_SINT,
        13 => F::R8G8_UNORM,
        14 => F::R8G8_SNORM,
        15 => F::R8G8_UINT,
        16 => F::R8G8_SINT,
        17 => F::R16G16_SFLOAT,
        18 => F::R16G16_UNORM,
        19 => F::R16G16_SNORM,
        20 => F::R16G16_UINT,
        21 => F::R16G16_SINT,
        22 => F::R32G32_SFLOAT,
        23 => F::R32G32_UINT,
        24 => F::R32G32_SINT,
        25 => F::R8G8B8_UNORM,
        26 => F::R8G8B8_SNORM,
        27 => F::R8G8B8_UINT,
        28 => F::R8G8B8_SINT,
        29 => F::R16G16B16_SFLOAT,
        30 => F::R16G16B16_UNORM,
        31 => F::R16G16B16_SNORM,
        32 => F::R16G16B16_UINT,
        33 => F::R16G16B16_SINT,
        34 => F::R32G32B32_SFLOAT,
        35 => F::R32G32B32_UINT,
        36 => F::R32G32B32_SINT,
        37 => F::R8G8B8A8_UNORM,
        38 => F::R8G8B8A8_SNORM,
        39 => F::R8G8B8A8_UINT,
        40 => F::R8G8B8A8_SINT,
        41 => F::R16G16B16A16_SFLOAT,
        42 => F::R16G16B16A16_UNORM,
        43 => F::R16G16B16A16_SNORM,
        44 => F::R16G16B16A16_UINT,
        45 => F::R16G16B16A16_SINT,
        46 => F::R32G32B32A32_SFLOAT,
        47 => F::R32G32B32A32_UINT,
        48 => F::R32G32B32A32_SINT,
        0x3d => F::A2B10G10R10_UNORM_PACK32,
        0x3e => F::A2B10G10R10_UINT_PACK32,
        0x3f => F::B10G11R11_UFLOAT_PACK32,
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
        0x69 => F::A2B10G10R10_SNORM_PACK32,
        0x6a => F::A2B10G10R10_SINT_PACK32,
        0x6b => F::A2B10G10R10_USCALED_PACK32,
        0x6c => F::A2B10G10R10_SSCALED_PACK32,
        0x9a => F::B8G8R8A8_UNORM,
        _ => return Err(Error::Unsupported(format!("NVN vertex format {nvn:#x}"))),
    };
    Ok((format, scalar(format)))
}
pub(super) fn scalar(format: v::Format) -> ScalarType {
    match format.as_raw() {
        13 | 20 | 27 | 34 | 41 | 48 | 55 | 62 | 68 | 74 | 81 | 88 | 95 | 98 | 101 | 104 | 107
        | 110 | 113 | 116 | 119 => ScalarType::Uint,
        14 | 21 | 28 | 35 | 42 | 49 | 56 | 63 | 69 | 75 | 82 | 89 | 96 | 99 | 102 | 105 | 108
        | 111 | 114 | 117 | 120 => ScalarType::Sint,
        _ => ScalarType::Float,
    }
}
pub(super) struct Vertices {
    pub bindings: Vec<v::VertexInputBindingDescription>,
    pub attributes: Vec<v::VertexInputAttributeDescription>,
    pub buffers: Vec<g::VertexBuffer>,
}
impl Executor {
    pub(super) fn fixed_buffer_input(
        &mut self,
        runtime: &Runtime,
        range: Range,
        transients: &mut Vec<u64>,
        readonly: Option<&shader::TranslatedShader>,
    ) -> Result<(u64, u64, u64), Error> {
        if let Some(error) = runtime.captured_storage_failure(range)? {
            return Err(error.context("queued fixed-function buffer input"));
        }
        if let Some(shader) = readonly {
            // The caller excluded all user shader writes. Attachments still
            // need a physical alias check: different wrappers are not proof
            // that a private vertex/index view is independent of this draw.
            if self
                .writable_storage_alias(runtime, shader, &[], range)?
                .is_none()
            {
                if let (Some(binding), _) =
                    self.readonly_storage_snapshot(runtime, range, transients)?
                {
                    static PRIVATE: std::sync::Once = std::sync::Once::new();
                    PRIVATE.call_once(|| eprintln!("nvn: vertex/index fetch reuses immutable native input views after excluding same-command writers and attachment aliases"));
                    return Ok(binding);
                }
            }
        }
        // Keep the real pool owner, including any same-command shader alias.
        // Immutable queue-time CPU fragments are copied before this consumer;
        // later live arena uploads cannot replace them after recording.
        static OWNER: std::sync::Once = std::sync::Once::new();
        OWNER.call_once(|| eprintln!("nvn: vertex/index same-owner input path retained for writable aliases or inputs without queued CPU fragments"));
        self.range_with_queued_inputs(runtime, range, transients)
    }

    pub(super) fn graphics_vertices(
        &mut self,
        runtime: &Runtime,
        state: &Snapshot,
        shader: &shader::TranslatedShader,
        transients: &mut Vec<u64>,
        readonly: bool,
    ) -> Result<Vertices, Error> {
        self.graphics_vertices_inputs(
            runtime,
            state,
            &shader.inputs,
            transients,
            readonly.then_some(shader),
        )
    }

    pub(super) fn graphics_vertices_inputs(
        &mut self,
        runtime: &Runtime,
        state: &Snapshot,
        inputs: &shader::Locations,
        transients: &mut Vec<u64>,
        readonly: Option<&shader::TranslatedShader>,
    ) -> Result<Vertices, Error> {
        let mut out = Vertices {
            bindings: Vec::new(),
            attributes: Vec::new(),
            buffers: Vec::new(),
        };
        let mut fixed = None;
        for location in 0..32 {
            if inputs.mask & (1 << location) == 0 {
                continue;
            }
            let attribute = state.attributes.get(location).copied().unwrap_or_default();
            let nvn = attribute & 0xff;
            if nvn == 0 {
                let (buffer, _, _) = if let Some(fixed) = fixed {
                    fixed
                } else {
                    let range = self.transient(&[0; 16], transients)?;
                    fixed = Some(range);
                    range
                };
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
                    out.buffers.push(g::VertexBuffer {
                        binding: 16,
                        buffer,
                        offset: 0,
                        size: 16,
                    });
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
            if out.bindings.iter().any(|b| b.binding == stream as u32) {
                continue;
            }
            let range = state.vertices[stream];
            let (buffer, offset, size) = self
                .fixed_buffer_input(
                    runtime,
                    Range {
                        address: range.address.value(),
                        size: range.size,
                    },
                    transients,
                    readonly,
                )
                .map_err(|error| {
                    error.context(format!(
                        "vertex stream {stream}, address={:#x}, size={:#x}",
                        range.address.value(),
                        range.size
                    ))
                })?;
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
            out.buffers.push(g::VertexBuffer {
                binding: stream as u32,
                buffer,
                offset,
                size,
            });
        }
        Ok(out)
    }
}
