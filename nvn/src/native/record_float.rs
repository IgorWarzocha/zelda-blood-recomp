use super::{Error, Runtime};
use crate::record::*;

impl Runtime {
    pub(super) fn record_float(&mut self, name: &str, cpu: &cpu::Cpu) -> Result<bool, Error> {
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
            _ => return Ok(false),
        };
        let command = self
            .commands
            .get_mut(&cpu.x[0])
            .ok_or(Error::Object(cpu.x[0]))?;
        if !command.is_recording() {
            return Err(Error::Recording(crate::RecordError::NotRecording));
        }
        command.emit(body);
        Ok(true)
    }
}
