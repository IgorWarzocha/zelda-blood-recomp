use super::{Error, Runtime};
use crate::record::*;

impl Runtime {
    pub(super) fn record_state(&self, name: &str, x: &[u64; 32]) -> Result<Option<Body>, Error> {
        let count = |raw: u64| {
            usize::try_from(raw as i32)
                .ok()
                .filter(|&n| n <= 16)
                .ok_or(Error::Argument)
        };
        let body = match name {
            "nvnCommandBufferSetPatchSize" => {
                if !(1..=32).contains(&(x[1] as u32)) {
                    return Err(Error::Argument);
                }
                let mut bytes = [0; 0x18];
                bytes[..4].copy_from_slice(&(x[1] as u32).to_le_bytes());
                Body::BindState(BindState {
                    kind: BindStateKind::PatchSize,
                    bytes,
                })
            }
            "nvnCommandBufferSetSampleMask" => {
                let mut bytes = [0; 0x18];
                bytes[..4].copy_from_slice(&(x[1] as u32).to_le_bytes());
                Body::BindState(BindState {
                    kind: BindStateKind::SampleMask,
                    bytes,
                })
            }
            "nvnCommandBufferBindBlendState"
            | "nvnCommandBufferBindColorState"
            | "nvnCommandBufferBindChannelMaskState"
            | "nvnCommandBufferBindMultisampleState"
            | "nvnCommandBufferBindPolygonState"
            | "nvnCommandBufferBindDepthStencilState" => {
                let (kind, size) = match name {
                    "nvnCommandBufferBindBlendState" => (BindStateKind::Blend, 8),
                    "nvnCommandBufferBindColorState" => (BindStateKind::Color, 4),
                    "nvnCommandBufferBindChannelMaskState" => (BindStateKind::ChannelMask, 4),
                    "nvnCommandBufferBindMultisampleState" => (BindStateKind::Multisample, 10),
                    "nvnCommandBufferBindPolygonState" => (BindStateKind::Polygon, 4),
                    _ => (BindStateKind::DepthStencil, 8),
                };
                let mut bytes = [0; 0x18];
                bytes[..size].copy_from_slice(&self.read(x[1], size)?);
                Body::BindState(BindState { kind, bytes })
            }
            "nvnCommandBufferBindVertexAttribState" => {
                let count = count(x[1])?;
                let bytes = self.read(x[2], count * 4)?;
                let mut state = [0; 16];
                for (word, bytes) in state.iter_mut().zip(bytes.chunks_exact(4)) {
                    *word = u32::from_le_bytes(bytes.try_into().unwrap());
                }
                Body::BindVattr(BindVertexAttrib {
                    first: 0,
                    count: count as i32,
                    state,
                })
            }
            "nvnCommandBufferBindVertexStreamState" => {
                let count = count(x[1])?;
                let bytes = self.read(x[2], count * 8)?;
                let mut streams = [VertexStream {
                    stride: 0,
                    divisor: 0,
                }; 16];
                for (stream, bytes) in streams.iter_mut().zip(bytes.chunks_exact(8)) {
                    stream.stride = u32::from_le_bytes(bytes[..4].try_into().unwrap());
                    stream.divisor = u32::from_le_bytes(bytes[4..].try_into().unwrap());
                }
                Body::BindVstream(BindVertexStream {
                    first: 0,
                    count: count as i32,
                    streams,
                })
            }
            "nvnCommandBufferBindVertexBuffer" | "nvnCommandBufferBindVertexBuffers" => {
                let first = count(x[1])?;
                let multiple = name.ends_with("Buffers");
                let n = if multiple { count(x[2])? } else { 1 };
                if first + n > 16 {
                    return Err(Error::Argument);
                }
                let mut ranges = [BufferRange {
                    address: GuestAddr::new(0),
                    size: 0,
                }; 16];
                if multiple {
                    let bytes = self.read(x[3], n * 16)?;
                    for (range, bytes) in ranges.iter_mut().zip(bytes.chunks_exact(16)) {
                        range.address = GuestAddr::new(super::memory::u64_at(bytes, 0));
                        range.size = super::memory::u64_at(bytes, 8);
                    }
                } else {
                    ranges[0] = BufferRange {
                        address: GuestAddr::new(x[2]),
                        size: x[3],
                    };
                }
                Body::BindVbuf(BindVertexBuffer {
                    first: first as i32,
                    count: n as i32,
                    ranges,
                })
            }
            "nvnCommandBufferSetViewport" => {
                let mut viewports = [Viewport {
                    x: 0.,
                    y: 0.,
                    width: 0.,
                    height: 0.,
                    near: 0.,
                    far: 1.,
                }; 16];
                viewports[0] = Viewport {
                    x: x[1] as i32 as f32,
                    y: x[2] as i32 as f32,
                    width: x[3] as i32 as f32,
                    height: x[4] as i32 as f32,
                    near: 0.,
                    far: 1.,
                };
                Body::Viewports(Viewports {
                    first: 0,
                    count: 1,
                    viewports,
                })
            }
            "nvnCommandBufferSetScissor" => Body::Scissor(Scissor {
                x: x[1] as i32,
                y: x[2] as i32,
                width: x[3] as i32,
                height: x[4] as i32,
            }),
            "nvnCommandBufferDiscardColor" => {
                let index = x[1] as i32;
                if !(0..8).contains(&index) {
                    return Err(Error::Argument);
                }
                Body::DiscardColor(index)
            }
            "nvnCommandBufferDiscardDepthStencil" => Body::DiscardDs,
            "nvnCommandBufferClearColor" => {
                let bytes = self.read(x[2], 16)?;
                let mut rgba = [0.; 4];
                for (value, bytes) in rgba.iter_mut().zip(bytes.chunks_exact(4)) {
                    *value = f32::from_le_bytes(bytes.try_into().unwrap());
                }
                Body::ClearColor(ClearColor {
                    index: x[1] as i32,
                    mask: x[3] as i32,
                    rgba,
                })
            }
            "nvnCommandBufferSetBlendColor" => {
                let bytes = self.read(x[1], 16)?;
                let mut rgba = [0.; 4];
                for (value, bytes) in rgba.iter_mut().zip(bytes.chunks_exact(4)) {
                    *value = f32::from_le_bytes(bytes.try_into().unwrap());
                }
                Body::BlendColor(BlendColor { rgba })
            }
            "nvnCommandBufferSetDepthClamp" => Body::DepthClamp(Flag {
                enabled: x[1] & 255 != 0,
            }),
            "nvnCommandBufferSetRenderEnable" => Body::RenderEnable(Flag {
                enabled: x[1] & 255 != 0,
            }),
            "nvnCommandBufferSetRasterizerDiscard" => Body::RasterDiscard(Flag {
                enabled: x[1] & 255 != 0,
            }),
            "nvnCommandBufferSetPrimitiveRestart" => Body::PrimRestart(PrimitiveRestart {
                enabled: x[1] & 255 != 0,
                index: x[2] as u32,
            }),
            _ => return Ok(None),
        };
        Ok(Some(body))
    }
}
