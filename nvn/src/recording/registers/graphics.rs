//! Final fixed-state writes between observable commands, preserving inherited fields.
use crate::{native::Error, record::*};

#[derive(Default)]
pub(crate) struct Graphics {
    pub blend: [Option<u64>; 8],
    pub color: Option<u32>,
    pub channel_mask: Option<u32>,
    pub polygon: Option<u32>,
    pub depth: Option<u64>,
    pub point_size: Option<f32>,
    pub alpha_ref: Option<f32>,
    pub sample_mask: Option<u32>,
    pub line_width: Option<f32>,
    pub patch_size: Option<u32>,
    pub alpha_to_coverage: Option<bool>,
    pub attributes: Option<[u32; 16]>,
    pub streams: Option<[VertexStream; 16]>,
    pub vertices: [Option<BufferRange>; 16],
    pub viewport: Option<Viewport>,
    pub scissor: Option<Scissor>,
    pub depth_range: Option<[f32; 2]>,
    pub stencil: [[Option<u32>; 3]; 2],
    pub polygon_offset: Option<[f32; 3]>,
    pub blend_color: Option<[f32; 4]>,
    pub depth_clamp: Option<bool>,
    pub discard: Option<bool>,
    pub render: Option<bool>,
    pub condition: Option<Option<RenderCondition>>,
    pub restart: Option<Option<u32>>,
    pub geometry_mode: Option<i32>,
    pub palettes: [Option<u64>; 16],
    pub shading_rate_viewport: Option<bool>,
}

fn slots(first: i32, count: i32) -> Result<std::ops::Range<usize>, Error> {
    let first = usize::try_from(first).map_err(|_| Error::Argument)?;
    let count = usize::try_from(count).map_err(|_| Error::Argument)?;
    let end = first
        .checked_add(count)
        .filter(|&n| n <= 16)
        .ok_or(Error::Argument)?;
    Ok(first..end)
}

impl Graphics {
    pub(super) fn supports(body: &Body) -> bool {
        matches!(
            body,
            Body::BindState(_)
                | Body::BindVattr(_)
                | Body::BindVstream(_)
                | Body::BindVbuf(_)
                | Body::Viewports(_)
                | Body::Scissor(_)
                | Body::DepthRange(_)
                | Body::Stencil(_)
                | Body::PolyOffset(_)
                | Body::BlendColor(_)
                | Body::DepthClamp(_)
                | Body::RasterDiscard(_)
                | Body::RenderEnable(_)
                | Body::RenderCond(_)
                | Body::PrimRestart(_)
                | Body::GeometryMode(_)
                | Body::VrsPalette(_)
                | Body::VrsMode(_)
        )
    }

    // Validation precedes every write, so a rejected command cannot alter a
    // previously accumulated run. Its original Body still owns the error.
    pub(crate) fn push(&mut self, body: &Body) -> Result<bool, Error> {
        match body {
            Body::BindState(bind) => {
                let word = u64::from_le_bytes(bind.bytes[..8].try_into().unwrap());
                match bind.kind {
                    BindStateKind::Blend => self.blend[(word & 7) as usize] = Some(word),
                    BindStateKind::Color => self.color = Some(word as u32),
                    BindStateKind::ChannelMask => self.channel_mask = Some(word as u32),
                    BindStateKind::Polygon => self.polygon = Some(word as u32),
                    BindStateKind::DepthStencil => self.depth = Some(word),
                    BindStateKind::PointSize => self.point_size = Some(f32::from_bits(word as u32)),
                    BindStateKind::AlphaRef => self.alpha_ref = Some(f32::from_bits(word as u32)),
                    BindStateKind::SampleMask => self.sample_mask = Some(word as u32),
                    BindStateKind::LineWidth => self.line_width = Some(f32::from_bits(word as u32)),
                    BindStateKind::RecordingMode => return Ok(false),
                    BindStateKind::PatchSize => {
                        let size = u32::try_from(word).map_err(|_| Error::Argument)?;
                        if !(1..=32).contains(&size) {
                            return Err(Error::Argument);
                        }
                        self.patch_size = Some(size);
                    }
                    BindStateKind::Multisample => {
                        if bind.bytes[1] > 1
                            || bind.bytes[4] > 1
                            || bind.bytes[5..].iter().any(|&b| b != 0)
                            || (bind.bytes[2] != 0 && bind.bytes[3] != 0)
                        {
                            return Err(Error::Unsupported(
                                "NVN multisample/coverage state".into(),
                            ));
                        }
                        self.alpha_to_coverage = Some(bind.bytes[2] != 0);
                    }
                }
            }
            Body::BindVattr(bind) => {
                let range = slots(bind.first, bind.count)?;
                let mut values = [0; 16];
                values[range.clone()].copy_from_slice(&bind.state[..range.len()]);
                self.attributes = Some(values);
            }
            Body::BindVstream(bind) => {
                let range = slots(bind.first, bind.count)?;
                let mut values = [VertexStream {
                    stride: 0,
                    divisor: 0,
                }; 16];
                values[range.clone()].copy_from_slice(&bind.streams[..range.len()]);
                self.streams = Some(values);
            }
            Body::BindVbuf(bind) => {
                let range = slots(bind.first, bind.count)?;
                for (slot, &range) in range.clone().zip(&bind.ranges[..range.len()]) {
                    self.vertices[slot] = Some(range);
                }
            }
            Body::Viewports(bind) => {
                if bind.first != 0 || bind.count != 1 {
                    return Err(Error::Unsupported("NVN multiple viewports".into()));
                }
                self.viewport = Some(bind.viewports[0]);
            }
            Body::Scissor(scissor) => self.scissor = Some(*scissor),
            Body::DepthRange(range) => self.depth_range = Some([range.near, range.far]),
            Body::Stencil(stencil) => {
                if stencil.face & !3 != 0 || stencil.face == 0 {
                    return Err(Error::Argument);
                }
                let (field, value) = match stencil.field {
                    StencilField::ValueMask => (0, stencil.value_mask),
                    StencilField::WriteMask => (1, stencil.mask),
                    StencilField::Reference => (2, stencil.reference),
                };
                for face in 0..2 {
                    if stencil.face & (1 << face) != 0 {
                        self.stencil[face][field] = Some(value as u32);
                    }
                }
            }
            Body::PolyOffset(offset) => {
                self.polygon_offset = Some([offset.units, offset.clamp, offset.factor]);
            }
            Body::BlendColor(color) => self.blend_color = Some(color.rgba),
            Body::DepthClamp(flag) => self.depth_clamp = Some(flag.enabled),
            Body::RasterDiscard(flag) => self.discard = Some(flag.enabled),
            Body::RenderEnable(flag) => {
                self.render = Some(flag.enabled);
                self.condition = Some(None);
            }
            Body::RenderCond(condition) => self.condition = Some(Some(*condition)),
            Body::PrimRestart(restart) => {
                self.restart = Some(restart.enabled.then_some(restart.index))
            }
            Body::GeometryMode(mode) => {
                if !(0..=2).contains(&mode.mode) {
                    return Err(Error::Unsupported("NVN geometry mode".into()));
                }
                self.geometry_mode = Some(mode.mode);
            }
            Body::VrsPalette(palette) => {
                let index = usize::try_from(palette.index)
                    .ok()
                    .filter(|&i| i < 16)
                    .ok_or(Error::Argument)?;
                self.palettes[index] = Some(if palette.enabled {
                    palette.packed
                } else {
                    0x5555_5555_5555_5555
                });
            }
            Body::VrsMode(mode) => self.shading_rate_viewport = Some(mode.enabled),
            // Resource leases and program/catalogue lookup remain ordinary
            // commands. This also excludes engine switches and guest work.
            _ => return Ok(false),
        }
        Ok(true)
    }
}
