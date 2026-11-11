use super::{Error, Executor};
use crate::record::*;

fn span(first: i32, count: i32) -> Result<std::ops::Range<usize>, Error> {
    let first = usize::try_from(first).map_err(|_| Error::Argument)?;
    let count = usize::try_from(count).map_err(|_| Error::Argument)?;
    let end = first
        .checked_add(count)
        .filter(|&n| n <= 16)
        .ok_or(Error::Argument)?;
    Ok(first..end)
}
impl Executor {
    pub(super) fn graphics_record(&mut self, body: &Body) -> Result<bool, Error> {
        let state = &mut self.graphics.snapshot;
        match body {
            Body::SetRt(targets) => {
                if !(0..=8).contains(&targets.count) {
                    return Err(Error::Argument);
                }
                self.graphics._texture_leases =
                    self.texture_owners.records(std::slice::from_ref(body));
                state.targets = Some(*targets);
            }
            Body::BindState(bind) => {
                let word = u64::from_le_bytes(bind.bytes[..8].try_into().unwrap());
                match bind.kind {
                    BindStateKind::Blend => state.blend[(word & 7) as usize] = word,
                    BindStateKind::Color => state.color = word as u32,
                    BindStateKind::ChannelMask => state.channel_mask = word as u32,
                    BindStateKind::Polygon => state.polygon = word as u32,
                    BindStateKind::DepthStencil => state.depth = word,
                    BindStateKind::PointSize => {
                        state.point_size = f32::from_bits(word as u32);
                        self.point_size = state.point_size;
                    }
                    BindStateKind::AlphaRef => state.alpha_ref = f32::from_bits(word as u32),
                    BindStateKind::SampleMask => state.sample_mask = word as u32,
                    BindStateKind::LineWidth => state.line_width = f32::from_bits(word as u32),
                    BindStateKind::RecordingMode => return Err(Error::Argument),
                    BindStateKind::PatchSize => {
                        state.patch_size = u32::try_from(word).map_err(|_| Error::Argument)?;
                        if !(1..=32).contains(&state.patch_size) {
                            return Err(Error::Argument);
                        }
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
                        state.alpha_to_coverage = bind.bytes[2] != 0;
                    }
                }
            }
            Body::BindVattr(bind) => {
                let range = span(bind.first, bind.count)?;
                state.attributes.fill(0);
                state.attributes[range.clone()].copy_from_slice(&bind.state[..range.len()]);
            }
            Body::BindVstream(bind) => {
                let range = span(bind.first, bind.count)?;
                state.streams.fill(VertexStream {
                    stride: 0,
                    divisor: 0,
                });
                state.streams[range.clone()].copy_from_slice(&bind.streams[..range.len()]);
            }
            Body::BindVbuf(bind) => {
                let range = span(bind.first, bind.count)?;
                state.vertices[range.clone()].copy_from_slice(&bind.ranges[..range.len()]);
            }
            Body::Viewports(bind) => {
                if bind.first != 0 || bind.count != 1 {
                    return Err(Error::Unsupported("NVN multiple viewports".into()));
                }
                let mut viewport = bind.viewports[0];
                viewport.near = state.depth_range[0];
                viewport.far = state.depth_range[1];
                state.viewport = Some(viewport);
                self.viewport_size = [viewport.width, viewport.height];
            }
            Body::Scissor(scissor) => state.scissor = Some(*scissor),
            Body::DepthRange(range) => {
                state.depth_range = [range.near, range.far];
                if let Some(viewport) = &mut state.viewport {
                    viewport.near = range.near;
                    viewport.far = range.far;
                }
            }
            Body::Stencil(stencil) => {
                if stencil.face & !3 != 0 || stencil.face == 0 {
                    return Err(Error::Argument);
                }
                let field = match stencil.field {
                    StencilField::ValueMask => (0, stencil.value_mask),
                    StencilField::WriteMask => (1, stencil.mask),
                    StencilField::Reference => (2, stencil.reference),
                };
                for face in 0..2 {
                    if stencil.face & (1 << face) != 0 {
                        state.stencil[face][field.0] = field.1 as u32;
                    }
                }
            }
            Body::PolyOffset(offset) => {
                state.polygon_offset = [offset.units, offset.clamp, offset.factor]
            }
            Body::BlendColor(color) => state.blend_color = color.rgba,
            Body::DepthClamp(flag) => state.depth_clamp = flag.enabled,
            Body::RasterDiscard(flag) => state.discard = flag.enabled,
            Body::RenderEnable(flag) => {
                state.render = flag.enabled;
                state.condition = None;
            }
            Body::RenderCond(condition) => state.condition = Some(*condition),
            Body::PrimRestart(restart) => state.restart = restart.enabled.then_some(restart.index),
            Body::GeometryMode(mode) if (0..=2).contains(&mode.mode) => {
                state.geometry_mode = mode.mode
            }
            Body::GeometryMode(_) => return Err(Error::Unsupported("NVN geometry mode".into())),
            Body::BindVrsImage(bind) => {
                self.graphics._shading_rate_leases =
                    self.texture_owners.records(std::slice::from_ref(body));
                state.shading_rate.image = (bind.texture.value() != 0).then_some(*bind);
                state.shading_rate.bound = state.shading_rate.image.is_some();
            }
            Body::VrsPalette(palette) => {
                let index = usize::try_from(palette.index)
                    .ok()
                    .filter(|&i| i < 16)
                    .ok_or(Error::Argument)?;
                state.shading_rate.palettes[index] = if palette.enabled {
                    palette.packed
                } else {
                    0x5555_5555_5555_5555
                };
            }
            Body::VrsMode(mode) => state.shading_rate.viewport = mode.enabled,
            _ => return Ok(false),
        }
        Ok(true)
    }
}
