//! Register-only SDK commands do not borrow renderer or scheduler state.
use super::Error;
use crate::record::*;

pub(super) enum Decoded {
    Body(Body),
    Empty,
}

pub(super) fn decode(name: &str, x: &[u64; 32]) -> Result<Option<Decoded>, Error> {
    let a = |n: usize| x[n] as i32;
    let address = GuestAddr::new;
    let body = match name {
        "nvnCommandBufferDrawArrays" | "nvnCommandBufferDrawArraysInstanced" => {
            let instances = if name.ends_with("Instanced") { a(5) } else { 1 };
            if instances <= 0 {
                return Ok(Some(Decoded::Empty));
            }
            Body::Draw(Draw {
                primitive: a(1),
                first: a(2),
                count: a(3),
                base_instance: if name.ends_with("Instanced") { a(4) } else { 0 },
                instances,
            })
        }
        "nvnCommandBufferDrawElements"
        | "nvnCommandBufferDrawElementsBaseVertex"
        | "nvnCommandBufferDrawElementsInstanced" => {
            let instances = if name.ends_with("Instanced") { a(7) } else { 1 };
            if instances <= 0 {
                return Ok(Some(Decoded::Empty));
            }
            Body::DrawIdx(DrawIndexed {
                primitive: a(1),
                index_type: a(2),
                count: a(3),
                index_buffer: address(x[4]),
                base_vertex: if name.ends_with("DrawElements") {
                    0
                } else {
                    a(5)
                },
                base_instance: if name.ends_with("Instanced") { a(6) } else { 0 },
                instances,
            })
        }
        "nvnCommandBufferDispatchCompute" => Body::Dispatch(Dispatch {
            x: a(1),
            y: a(2),
            z: a(3),
            caller: address(x[30]),
        }),
        "nvnCommandBufferDrawElementsIndirect" => Body::DrawIdxInd(DrawIndexedIndirect {
            primitive: a(1),
            index_type: a(2),
            index_buffer: address(x[3]),
            indirect: address(x[4]),
        }),
        "nvnCommandBufferDispatchComputeIndirect" => Body::DispatchInd(DispatchIndirect {
            indirect: address(x[1]),
            caller: address(x[30]),
        }),
        "nvnCommandBufferBindUniformBuffer" => Body::BindUbo(BindBuffer {
            stage: a(1),
            index: a(2),
            address: address(x[3]),
            size: x[4],
        }),
        "nvnCommandBufferBindStorageBuffer" => Body::BindSsbo(BindBuffer {
            stage: a(1),
            index: a(2),
            address: address(x[3]),
            size: x[4],
        }),
        "nvnCommandBufferCopyBufferToBuffer" => Body::CopyB2B(CopyBuffer {
            src: address(x[1]),
            dst: address(x[2]),
            size: x[3],
        }),
        "nvnCommandBufferClearBuffer" => Body::ClearBuf(ClearBuffer {
            address: address(x[1]),
            size: x[2],
            value: x[3] as u32,
        }),
        "nvnCommandBufferBarrier" => Body::Barrier(Barrier { bits: a(1) }),
        "nvnCommandBufferWaitSync" => Body::WaitSync(WaitSync {
            sync: address(x[1]),
        }),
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
        "nvnCommandBufferBindTexture"
        | "nvnCommandBufferBindImage"
        | "nvnCommandBufferBindSeparateTexture"
        | "nvnCommandBufferBindSeparateSampler" => {
            let mut handles = [0; 32];
            handles[0] = x[3];
            let record = BindHandles {
                stage: x[1] as i32,
                first: x[2] as i32,
                count: 1,
                handles: Operand::Immediate(handles),
            };
            if name.ends_with("Image") {
                Body::BindImg(record)
            } else if name.ends_with("Sampler") {
                Body::BindSamp(record)
            } else {
                Body::BindTex(record)
            }
        }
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
        _ => return Ok(None),
    };
    Ok(Some(Decoded::Body(body)))
}
