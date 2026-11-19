use super::Error;
use crate::record::*;

pub(super) fn decode(name: &str, cpu: &cpu::Cpu) -> Result<Option<Body>, Error> {
    let float = |index| f32::from_bits(cpu.v[index] as u32);
    let body = match name {
        "nvnCommandBufferSetPointSize"
        | "nvnCommandBufferSetAlphaRef"
        | "nvnCommandBufferSetLineWidth" => {
            let value = float(0);
            if !value.is_finite() || (!name.ends_with("AlphaRef") && value <= 0.) {
                return Err(Error::Argument);
            }
            let kind = match name {
                "nvnCommandBufferSetPointSize" => BindStateKind::PointSize,
                "nvnCommandBufferSetAlphaRef" => BindStateKind::AlphaRef,
                _ => BindStateKind::LineWidth,
            };
            let mut bytes = [0; 0x18];
            bytes[..4].copy_from_slice(&value.to_le_bytes());
            Body::BindState(BindState { kind, bytes })
        }
        "nvnCommandBufferClearDepthStencil" => Body::ClearDs(ClearDepthStencil {
            depth: float(0),
            depth_mask: i32::from(cpu.x[1] & 255 != 0),
            stencil: cpu.x[2] as i32,
            stencil_mask: cpu.x[3] as i32,
        }),
        "nvnCommandBufferSetDepthRange" => Body::DepthRange(DepthRange {
            near: float(0),
            far: float(1),
        }),
        "nvnCommandBufferSetPolygonOffsetClamp" => Body::PolyOffset(PolygonOffset {
            factor: float(0),
            units: float(1),
            clamp: float(2),
        }),
        _ => return Ok(None),
    };
    Ok(Some(body))
}
