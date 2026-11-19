//! Host-record sizes. `nvn_api_cmd.c` uses `rec` and `RECN`; array binds and
//! pushes store the counted prefix, not the full reserved array.

use super::Body;

pub fn encoded_len(body: &Body) -> u64 {
    let payload = match body {
        Body::Begin | Body::End | Body::DiscardDs => 0,
        Body::Jump(_)
        | Body::Call(_)
        | Body::ResetCounter(_)
        | Body::WaitSync(_)
        | Body::DepthRange(_) => 8,
        Body::SignalEvent(_)
        | Body::WaitEvent(_)
        | Body::ReportCounter(_)
        | Body::Scissor(_)
        | Body::BindProgram(_)
        | Body::RenderCond(_)
        | Body::DispatchInd(_)
        | Body::VrsPalette(_)
        | Body::ClearDs(_)
        | Body::SetTexPool(_)
        | Body::SetSampPool(_)
        | Body::BlendColor(_)
        | Body::CopyStride(_) => 16,
        Body::Barrier(_) | Body::PrimRestart(_) => 8,
        Body::CopyB2B(_)
        | Body::DrawIdxInd(_)
        | Body::ClearBuf(_)
        | Body::Dispatch(_)
        | Body::ClearColor(_)
        | Body::BindUbo(_)
        | Body::BindSsbo(_) => 24,
        Body::UpdateUb(update) => 16 + update.data.len() as u64,
        Body::SetRt(_) => 240,
        Body::Viewports(_) => 392,
        Body::BindState(_) => 28,
        Body::BindVattr(bind) => 8 + 4 * nonneg(bind.count),
        Body::BindVstream(bind) => 8 + 8 * nonneg(bind.count),
        Body::BindVbuf(bind) => 8 + 16 * nonneg(bind.count),
        Body::BindTex(bind) | Body::BindSamp(bind) | Body::BindImg(bind) => {
            24 + 8 * nonneg(bind.count)
        }
        Body::Stencil(_) | Body::Draw(_) | Body::DrawMesh(_) => 20,
        Body::PolyOffset(_) => 12,
        Body::DrawIdx(_) => 32,
        Body::CopyB2T(_) | Body::CopyT2B(_) => 64,
        Body::CopyT2T(_) => 104,
        Body::ClearTex(_) => 72,
        Body::DepthClamp(_)
        | Body::DiscardColor(_)
        | Body::RenderEnable(_)
        | Body::RasterDiscard(_)
        | Body::VrsMode(_)
        | Body::GeometryMode(_) => 4,
        Body::PushConst(push) => 24 + nonneg(push.bytes),
        Body::DrawMeshInd(_) => 40,
        Body::BindVrsImage(_) => 32,
    };
    (8 + payload + 7) & !7
}

fn nonneg(count: i32) -> u64 {
    u64::from(u32::try_from(count).unwrap_or(0))
}
