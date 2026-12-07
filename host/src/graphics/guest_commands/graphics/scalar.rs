//! Immediate integer graphics writes, shared with the ordinary SDK path.
use super::Graphics;
use crate::graphics::guest_commands::arguments::{self, Invalid};
use crate::graphics::guest_shaders::Range;

#[derive(Clone, Copy)]
pub(in crate::graphics::guest_commands) enum Kind {
    Scissor,
    RenderEnable,
    RasterDiscard,
    DepthClamp,
    RateViewport,
    Restart,
    Geometry,
    SampleMask,
    PatchSize,
    Vertex,
}

#[derive(Clone, Copy)]
pub(in crate::graphics::guest_commands) enum Write {
    Scissor([i32; 4]),
    RenderEnable(bool),
    RasterDiscard(bool),
    DepthClamp(bool),
    RateViewport(bool),
    Restart(Option<u32>),
    Geometry(u32),
    SampleMask(u32),
    PatchSize(u32),
    Vertex(usize, Range),
}

impl Kind {
    pub(in crate::graphics::guest_commands) const fn named(name: &str) -> Option<Self> {
        Some(match name.as_bytes() {
            b"nvnCommandBufferSetScissor" => Self::Scissor,
            b"nvnCommandBufferSetRenderEnable" => Self::RenderEnable,
            b"nvnCommandBufferSetRasterizerDiscard" => Self::RasterDiscard,
            b"nvnCommandBufferSetDepthClamp" => Self::DepthClamp,
            b"nvnCommandBufferSetShadingRatePaletteMode" => Self::RateViewport,
            b"nvnCommandBufferSetPrimitiveRestart" => Self::Restart,
            b"nvnCommandBufferSetGeometryProcessingMode" => Self::Geometry,
            b"nvnCommandBufferSetSampleMask" => Self::SampleMask,
            b"nvnCommandBufferSetPatchSize" => Self::PatchSize,
            b"nvnCommandBufferBindVertexBuffer" => Self::Vertex,
            _ => return None,
        })
    }

    pub(in crate::graphics::guest_commands) fn decode(
        self,
        x: &[u64; 32],
    ) -> Result<Write, Invalid> {
        Ok(match self {
            Self::Scissor => Write::Scissor([x[1] as i32, x[2] as i32, x[3] as i32, x[4] as i32]),
            Self::RenderEnable => Write::RenderEnable(x[1] as u8 != 0),
            Self::RasterDiscard => Write::RasterDiscard(x[1] as u8 != 0),
            Self::DepthClamp => Write::DepthClamp(x[1] as u8 != 0),
            Self::RateViewport => Write::RateViewport(x[1] as u32 == 1),
            Self::Restart => Write::Restart((x[1] as u8 != 0).then_some(x[2] as u32)),
            Self::Geometry => Write::Geometry(arguments::count(x[1], 2)? as u32),
            Self::SampleMask => Write::SampleMask(x[1] as u32),
            Self::PatchSize => {
                let size = arguments::count(x[1], 32)? as u32;
                if size == 0 {
                    return Err(Invalid::PatchSize);
                }
                Write::PatchSize(size)
            }
            Self::Vertex => {
                let slot = arguments::count(x[1], 16)?;
                if slot == 16 {
                    return Err(Invalid::VertexSlot);
                }
                Write::Vertex(
                    slot,
                    Range {
                        address: x[2],
                        size: x[3],
                    },
                )
            }
        })
    }
}

impl Write {
    #[inline]
    pub(in crate::graphics::guest_commands) fn matches(&self, graphics: &Graphics) -> bool {
        match *self {
            Self::Scissor(v) => graphics.scissor == Some(v),
            Self::RenderEnable(v) => {
                graphics.render_mode
                    == Some(if v {
                        super::RenderMode::Enabled
                    } else {
                        super::RenderMode::Disabled
                    })
            }
            Self::RasterDiscard(v) => graphics.raster_discard == Some(v),
            Self::DepthClamp(v) => graphics.depth_clamp == Some(v),
            Self::RateViewport(v) => graphics.rate_viewport == Some(v),
            Self::Restart(v) => graphics.restart == Some(v),
            Self::Geometry(v) => graphics.geometry_mode == Some(v),
            Self::SampleMask(v) => graphics.sample_mask == Some(v),
            Self::PatchSize(v) => graphics.patch_size == Some(v),
            Self::Vertex(slot, v) => graphics.vertices[slot] == Some(v),
        }
    }

    pub(in crate::graphics::guest_commands) fn apply(self, graphics: &mut Graphics) {
        match self {
            Self::Scissor(v) => graphics.scissor = Some(v),
            Self::RenderEnable(v) => {
                graphics.render_mode = Some(if v {
                    super::RenderMode::Enabled
                } else {
                    super::RenderMode::Disabled
                });
            }
            Self::RasterDiscard(v) => graphics.raster_discard = Some(v),
            Self::DepthClamp(v) => graphics.depth_clamp = Some(v),
            Self::RateViewport(v) => graphics.rate_viewport = Some(v),
            Self::Restart(v) => graphics.restart = Some(v),
            Self::Geometry(v) => graphics.geometry_mode = Some(v),
            Self::SampleMask(v) => graphics.sample_mask = Some(v),
            Self::PatchSize(v) => graphics.patch_size = Some(v),
            Self::Vertex(slot, v) => graphics.vertices[slot] = Some(v),
        }
    }
}
