use super::{Error, Runtime};
use crate::record::*;

impl Runtime {
    pub(super) fn record_stream(&mut self, name: &str, x: &[u64; 32]) -> Result<bool, Error> {
        if matches!(
            name,
            "nvnCommandBufferPushComputeConstants"
                | "nvnCommandBufferPushGraphicsConstants"
                | "nvnCommandBufferPushComputeConstantsDeferred"
                | "nvnCommandBufferPushGraphicsConstantsDeferred"
        ) {
            let compute = name.contains("Compute");
            let deferred = name.ends_with("Deferred");
            let size = (x[3] as u32).min(256);
            let bytes = if deferred {
                Vec::new()
            } else {
                self.read(x[4], size as usize)?
            };
            let command = self.commands.get_mut(&x[0]).ok_or(Error::Object(x[0]))?;
            if !command.is_recording() {
                return Err(Error::Recording(crate::RecordError::NotRecording));
            }
            if deferred {
                command.push_constants_deferred(
                    compute,
                    x[1] as i32,
                    x[2] as i32,
                    GuestAddr::new(x[4]),
                    size,
                );
            } else {
                command.push_constants(compute, x[1] as i32, x[2] as i32, &bytes);
            }
            return Ok(true);
        }
        let body = match name {
            "nvnCommandBufferSetGeometryProcessingMode" => {
                if x[1] > 2 {
                    return Err(Error::Argument);
                }
                Body::GeometryMode(GeometryMode { mode: x[1] as i32 })
            }
            "nvnCommandBufferDrawMeshTasks" => Body::DrawMesh(DrawMesh {
                first: x[1] as u32,
                count: [x[2] as u32, 1, 1],
                is_3d: false,
            }),
            "nvnCommandBufferDrawMeshTasks3D" => Body::DrawMesh(DrawMesh {
                first: 0,
                count: [x[1] as u32, x[2] as u32, x[3] as u32],
                is_3d: true,
            }),
            "nvnCommandBufferDrawMeshTasksIndirect"
            | "nvnCommandBufferDrawMeshTasks3DIndirect"
            | "nvnCommandBufferMultiDrawMeshTasksIndirect"
            | "nvnCommandBufferMultiDrawMeshTasks3DIndirect"
            | "nvnCommandBufferMultiDrawMeshTasksIndirectCount"
            | "nvnCommandBufferMultiDrawMeshTasks3DIndirectCount" => {
                let has_count = name.ends_with("Count");
                let multi = name.contains("Multi");
                Body::DrawMeshInd(DrawMeshIndirect {
                    address: GuestAddr::new(x[1]),
                    count_address: GuestAddr::new(if has_count { x[2] } else { 0 }),
                    max_draws: if multi {
                        x[if has_count { 3 } else { 2 }] as i32
                    } else {
                        1
                    },
                    stride: if multi {
                        x[if has_count { 4 } else { 3 }] as i32
                    } else {
                        0
                    },
                    is_3d: name.contains("3D"),
                    has_count,
                    multi,
                })
            }
            "nvnCommandBufferSetStencilValueMask" => Body::Stencil(Stencil {
                face: x[1] as i32,
                value_mask: x[2] as i32,
                mask: 0,
                reference: 0,
                field: StencilField::ValueMask,
            }),
            "nvnCommandBufferSetStencilMask" => Body::Stencil(Stencil {
                face: x[1] as i32,
                value_mask: 0,
                mask: x[2] as i32,
                reference: 0,
                field: StencilField::WriteMask,
            }),
            "nvnCommandBufferSetStencilRef" => Body::Stencil(Stencil {
                face: x[1] as i32,
                value_mask: 0,
                mask: 0,
                reference: x[2] as i32,
                field: StencilField::Reference,
            }),
            _ => return Ok(false),
        };
        let command = self.commands.get_mut(&x[0]).ok_or(Error::Object(x[0]))?;
        if !command.is_recording() {
            return Err(Error::Recording(crate::RecordError::NotRecording));
        }
        command.emit(body);
        Ok(true)
    }
}
