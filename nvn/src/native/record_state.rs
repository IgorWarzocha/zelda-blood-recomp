//! State records decoded from the exact input admitted by record_operands.
use crate::record::*;

pub(super) fn decode(name: &str, x: &[u64; 32], bytes: &[u8]) -> Body {
    match name {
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
            let mut state = [0; 0x18];
            state[..size].copy_from_slice(bytes);
            Body::BindState(BindState { kind, bytes: state })
        }
        "nvnCommandBufferBindVertexAttribState" => {
            let count = bytes.len() / 4;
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
            let count = bytes.len() / 8;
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
            let first = x[1] as i32;
            let multiple = name.ends_with("Buffers");
            let n = if multiple { x[2] as i32 } else { 1 };
            let mut ranges = [BufferRange {
                address: GuestAddr::new(0),
                size: 0,
            }; 16];
            if multiple {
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
                first,
                count: n,
                ranges,
            })
        }
        "nvnCommandBufferClearColor" => {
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
            let mut rgba = [0.; 4];
            for (value, bytes) in rgba.iter_mut().zip(bytes.chunks_exact(4)) {
                *value = f32::from_le_bytes(bytes.try_into().unwrap());
            }
            Body::BlendColor(BlendColor { rgba })
        }
        _ => unreachable!("validated CPU state record"),
    }
}
