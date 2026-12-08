//! Fast lock-free scalar command decoding shared between `recorder_service`
//! (without acquiring `owners.gpu`) and the ordinary SDK command recorder.
use super::{
    BootFault, add,
    capture::{Buffer, Cmd, DeferredKind, RecorderOwner},
    count,
    graphics::{Condition, RenderMode},
};
use crate::graphics::{guest_shaders::Range, native_backend::Call};
use std::sync::TryLockError;

#[derive(Clone, Copy)]
pub(crate) enum Decline {
    Contended,
    NoCurrent,
    DifferentCurrent,
    Retired,
    Closed,
    Capacity,
    Arguments,
    SegmentFull,
}

#[derive(Clone, Copy)]
pub(in crate::graphics) enum ScalarOp {
    Uniform,
    Storage,
    Texture,
    Sampler,
    Image,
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
pub(in crate::graphics) struct ScalarOperation(ScalarOp);

impl ScalarOperation {
    pub(in crate::graphics) const fn named(name: &str) -> Option<Self> {
        use ScalarOp as S;
        Some(Self(match name.as_bytes() {
            b"nvnCommandBufferBindUniformBuffer" => S::Uniform,
            b"nvnCommandBufferBindStorageBuffer" => S::Storage,
            b"nvnCommandBufferBindTexture" | b"nvnCommandBufferBindSeparateTexture" => S::Texture,
            b"nvnCommandBufferBindSeparateSampler" => S::Sampler,
            b"nvnCommandBufferBindImage" => S::Image,
            b"nvnCommandBufferSetScissor" => S::Scissor,
            b"nvnCommandBufferSetRenderEnable" => S::RenderEnable,
            b"nvnCommandBufferSetRasterizerDiscard" => S::RasterDiscard,
            b"nvnCommandBufferSetDepthClamp" => S::DepthClamp,
            b"nvnCommandBufferSetShadingRatePaletteMode" => S::RateViewport,
            b"nvnCommandBufferSetPrimitiveRestart" => S::Restart,
            b"nvnCommandBufferSetGeometryProcessingMode" => S::Geometry,
            b"nvnCommandBufferSetSampleMask" => S::SampleMask,
            b"nvnCommandBufferSetPatchSize" => S::PatchSize,
            b"nvnCommandBufferBindVertexBuffer" => S::Vertex,
            _ => return None,
        }))
    }

    pub(super) fn decode(self, x: &[u64; 32]) -> Result<Cmd, BootFault> {
        use ScalarOp as S;
        Ok(match self.0 {
            S::Uniform | S::Storage => {
                let stage = count(x[1], 7)? as u8;
                let uniform = matches!(self.0, S::Uniform);
                let limit = if uniform { 18 } else { 16 };
                let slot = count(x[2], limit)?;
                if slot == limit {
                    return Err(super::fault("invalid NVN buffer slot"));
                }
                let range = super::effective_buffer(x[3], x[4], uniform)?;
                if uniform {
                    Cmd::BindUniform1 {
                        stage,
                        slot: slot as u8,
                        range,
                    }
                } else {
                    Cmd::BindStorage1 {
                        stage,
                        slot: slot as u8,
                        range,
                    }
                }
            }
            S::Texture | S::Sampler | S::Image => {
                let stage = count(x[1], 7)? as u8;
                let (kind, limit) = match self.0 {
                    S::Texture => (DeferredKind::Texture, 128),
                    S::Sampler => (DeferredKind::Sampler, 128),
                    S::Image => (DeferredKind::Image, 32),
                    _ => unreachable!(),
                };
                let slot = count(x[2], limit)?;
                if slot == limit {
                    return Err(super::fault("invalid NVN descriptor slot"));
                }
                Cmd::BindHandle1 {
                    stage,
                    kind,
                    slot: slot as u8,
                    handle: x[3],
                }
            }
            S::Scissor => Cmd::SetScissor([x[1] as i32, x[2] as i32, x[3] as i32, x[4] as i32]),
            S::RenderEnable => Cmd::SetRenderMode(if x[1] as u8 != 0 {
                RenderMode::Enabled
            } else {
                RenderMode::Disabled
            }),
            S::RasterDiscard => Cmd::SetRasterDiscard(x[1] as u8 != 0),
            S::DepthClamp => Cmd::SetDepthClamp(x[1] as u8 != 0),
            S::RateViewport => Cmd::SetRateViewport(x[1] as u32 == 1),
            S::Restart => Cmd::SetRestart((x[1] as u8 != 0).then_some(x[2] as u32)),
            S::Geometry => Cmd::SetGeometryMode(count(x[1], 2)? as u32),
            S::SampleMask => Cmd::SetSampleMask(x[1] as u32),
            S::PatchSize => {
                let size = count(x[1], 32)? as u32;
                if size == 0 {
                    return Err(super::fault("NVN tessellation patch must contain vertices"));
                }
                Cmd::SetPatchSize(size)
            }
            S::Vertex => {
                let slot = count(x[1], 16)?;
                if slot == 16 {
                    return Err(super::fault("invalid NVN vertex buffer slot"));
                }
                x[2].checked_add(x[3])
                    .ok_or_else(|| super::fault("NVN address overflow"))?;
                Cmd::BindVertexBuffer1 {
                    slot: slot as u8,
                    range: Range {
                        address: x[2],
                        size: x[3],
                    },
                }
            }
        })
    }

    pub(super) fn record(self, buffer: &mut Buffer, call: &mut Call<'_>) -> Result<(), BootFault> {
        let cmd = self.decode(&call.cpu.x)?;
        if !buffer.can_charge(16) {
            return buffer.refill_command(call, 16);
        }
        buffer.charge(16)?;
        buffer.push_cmd(cmd)?;
        Ok(())
    }

    /// Directly push onto the active open `Vec<Cmd>` when capacity and
    /// command memory permit; declines cleanly without allocating or faulting
    /// the FP environment.
    pub(in crate::graphics) fn apply(
        self,
        owner: &RecorderOwner,
        x: &[u64; 32],
    ) -> Result<(), Decline> {
        const BYTES: u64 = 16;
        let mut recorder = match owner.state().try_lock() {
            Ok(recorder) => recorder,
            Err(TryLockError::WouldBlock | TryLockError::Poisoned(_)) => {
                return Err(Decline::Contended);
            }
        };
        if !owner.registered() {
            return Err(Decline::Retired);
        }
        let buffer = recorder.buffer.as_mut().ok_or(Decline::Retired)?;
        if !buffer.can_charge(BYTES) {
            return Err(Decline::Capacity);
        }
        let used = buffer
            .command_used
            .checked_add(BYTES)
            .ok_or(Decline::Capacity)?;
        let draft = buffer.open.as_mut().ok_or(Decline::Closed)?;
        if draft.cmds.len() == draft.cmds.capacity() {
            return Err(Decline::SegmentFull);
        }
        let list_bytes = draft
            .command_bytes
            .checked_add(BYTES)
            .ok_or(Decline::Capacity)?;
        let cmd = self.decode(x).map_err(|_| Decline::Arguments)?;
        draft.cmds.push(cmd);
        draft.command_bytes = list_bytes;
        buffer.command_used = used;
        recorder.note_local(false, true);
        Ok(())
    }
}

pub(super) fn _keep_condition_used(_: Condition) {}
