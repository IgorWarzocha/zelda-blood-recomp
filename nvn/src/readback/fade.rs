use super::{DiagnosticReadback, Release};
use crate::{
    Device, Error, Program,
    allocation::{Buffer, Span},
    commands::Op,
    scene::{DrawDiagnostics, FadeOperand},
};
use ash::vk;
use std::sync::Arc;

pub(crate) struct FadeRead {
    stage: Arc<Buffer>,
    ranges: Vec<(Role, Range)>,
    fetch: Option<VertexInputs>,
}

#[derive(Clone, Copy)]
enum Role {
    C7,
    Palette,
    Weights(u32),
    Indices(vk::IndexType),
}

struct Range {
    offset: u64,
    size: u64,
    guest: u64,
    physical: u64,
}

#[derive(Debug)]
pub struct FadeValues {
    pub fragment_c7: Option<OperandWords>,
    pub vertex_palette: Option<OperandWords>,
    /// Source-alpha factor excluding the vertex shader's interpolated color.
    pub constant_alpha_scale: Option<f32>,
    pub vertex_inputs: Option<VertexInputs>,
}

#[derive(Debug)]
pub struct VertexInputs {
    pub attributes: Vec<vk::VertexInputAttributeDescription>,
    pub bindings: Vec<vk::VertexInputBindingDescription>,
    pub streams: Vec<(u32, OperandWords)>,
    pub indices: Option<(vk::IndexType, OperandWords)>,
}

#[derive(Debug)]
pub struct OperandWords {
    pub guest_address: u64,
    pub device_address: u64,
    pub words: Vec<u32>,
    pub as_float: Vec<f32>,
}

impl FadeRead {
    pub(crate) fn compile(
        device: &Device,
        draw: &DrawDiagnostics,
    ) -> Result<Option<(Program, Self)>, Error> {
        let mut sources: Vec<(Role, &FadeOperand)> = Vec::new();
        sources.extend(draw.fragment_c7.iter().map(|s| (Role::C7, s)));
        sources.extend(draw.vertex_palette.iter().map(|s| (Role::Palette, s)));
        let fetch = draw.vertex_fetch.as_ref().map(|fetch| {
            sources.extend(
                fetch
                    .weight_streams
                    .iter()
                    .map(|(slot, data)| (Role::Weights(*slot), data)),
            );
            sources.extend(
                fetch
                    .index
                    .iter()
                    .map(|(format, data)| (Role::Indices(*format), data)),
            );
            VertexInputs {
                attributes: fetch.attributes.clone(),
                bindings: fetch.bindings.clone(),
                streams: Vec::new(),
                indices: None,
            }
        });
        sources.retain(|(_, s)| s.data.span.offset % 4 == 0 && s.data.size() % 4 == 0);
        let mut size = 0;
        let ranges: Vec<_> = sources
            .iter()
            .map(|(kind, s)| {
                let offset = size;
                size += s.data.size();
                (
                    *kind,
                    Range {
                        offset,
                        size: s.data.size(),
                        guest: s.guest,
                        physical: s.data.address(),
                    },
                )
            })
            .collect();
        if size == 0 {
            return Ok(None);
        }
        let stage = Buffer::readback(device.context(), size)?;
        let target = Span {
            buffer: stage.clone(),
            offset: 0,
            len: size,
        };
        let program = device.compile(|r| {
            for ((_, s), (_, range)) in sources.into_iter().zip(&ranges) {
                r.attach(&s.data, true, false, false)?;
                r.ops.push(Op::Copy {
                    origin: crate::commands::CopyOrigin::Helper,
                    src: s.data.span.clone(),
                    dst: target.slice(range.offset, range.size),
                });
            }
            r.ops.push(Op::HostRead(Release::Diagnostic(target)));
            Ok(())
        })?;
        Ok(Some((
            program,
            Self {
                stage,
                ranges,
                fetch,
            },
        )))
    }

    // The reader is called only by the validated retained WSI callback.
    pub(crate) fn summarize_completed(self) -> Result<FadeValues, Error> {
        let mapped = DiagnosticReadback {
            data: self.stage.map_readback()?,
            stage: self.stage,
        };
        let mut fragment_c7 = None;
        let mut vertex_palette = None;
        let mut vertex_inputs = self.fetch;
        for (kind, r) in self.ranges {
            let start = r.offset as usize;
            let words = mapped.bytes()[start..start + r.size as usize]
                .chunks_exact(4)
                .map(|word| u32::from_le_bytes(word.try_into().unwrap()))
                .collect::<Vec<_>>();
            let data = OperandWords {
                guest_address: r.guest,
                device_address: r.physical,
                as_float: match kind {
                    Role::C7 | Role::Palette => {
                        words.iter().map(|&word| f32::from_bits(word)).collect()
                    }
                    _ => Vec::new(),
                },
                words,
            };
            match kind {
                Role::C7 => fragment_c7 = Some(data),
                Role::Palette => vertex_palette = Some(data),
                Role::Weights(slot) => vertex_inputs.as_mut().unwrap().streams.push((slot, data)),
                Role::Indices(format) => {
                    vertex_inputs.as_mut().unwrap().indices = Some((format, data))
                }
            }
        }
        let constant_alpha_scale = fragment_c7.as_ref().and_then(|c| {
            let (a, b, scale) = (
                *c.as_float.get(3)?,
                *c.as_float.get(7)?,
                *c.as_float.get(8)?,
            );
            (a.is_finite() && b.is_finite() && scale.is_finite())
                .then(|| (a + b).clamp(0., 1.) * scale)
        });
        Ok(FadeValues {
            fragment_c7,
            vertex_palette,
            constant_alpha_scale,
            vertex_inputs,
        })
    }
}
