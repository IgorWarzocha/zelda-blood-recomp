use std::sync::Arc;

use audio::audren::{Parameter, RendererPhase};
use audio::runtime::Runtime;
use kernel::EventId;

use crate::{
    Buffer, BufferList, Error, Handle, Request, Response, Service, ServiceContext, write_out,
};

use super::{Shared, audio_error, u32_arg};

const UPDATE_LIMIT: usize = 16 * 1024 * 1024;

pub(super) struct RendererService {
    shared: Arc<Shared>,
    runtime: Option<Arc<Runtime>>,
    parameter: Parameter,
    owner: kernel::Handle,
    event: EventId,
}

impl std::fmt::Debug for RendererService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AudioRenderer")
            .field("event", &self.event)
            .finish()
    }
}

impl RendererService {
    pub(super) fn new(
        shared: Arc<Shared>,
        runtime: Arc<Runtime>,
        parameter: Parameter,
        owner: kernel::Handle,
        event: EventId,
    ) -> Self {
        Self {
            shared,
            runtime: Some(runtime),
            parameter,
            owner,
            event,
        }
    }
}

impl Drop for RendererService {
    fn drop(&mut self) {
        // Worker callbacks never wait for the kernel lock. A busy kernel owner
        // drains their deferred events after this join, before unlocking.
        drop(self.runtime.take());
        (self.shared.close)(self.owner);
    }
}

impl Service for RendererService {
    fn dispatch(
        &mut self,
        rq: &Request<'_>,
        rs: &mut Response,
        cx: &mut ServiceContext<'_>,
    ) -> Result<(), Error> {
        let runtime = self
            .runtime
            .as_ref()
            .ok_or(Error::Fatal("audren: renderer closed"))?;
        match rq.command {
            0 => write_out(rs, &self.parameter.sample_rate.to_le_bytes()),
            1 => write_out(rs, &self.parameter.sample_count.to_le_bytes()),
            2 => write_out(rs, &self.parameter.mix_buffer_count.to_le_bytes()),
            3 => {
                let phase = match runtime.phase().map_err(audio_error)? {
                    RendererPhase::Started => 0u32,
                    RendererPhase::Stopped => 1,
                };
                write_out(rs, &phase.to_le_bytes())
            }
            4 | 10 => {
                let input = pick(&rq.a, &rq.x, 0);
                let output = pick(&rq.b, &rq.c, 0);
                let perf = pick(&rq.b, &rq.c, 1);
                if input.size == 0 || output.size == 0 {
                    return Err(Error::Fatal("audren: update buffers missing"));
                }
                let input = cx.read_buffer(input, UPDATE_LIMIT)?;
                let out_len = bounded_size(output)?;
                let perf_len = bounded_size(perf)?;
                let mut bytes = vec![0; out_len];
                runtime
                    .request_update(&input, &mut bytes, perf_len)
                    .map_err(audio_error)?;
                cx.write_buffer(output, &bytes)?;
                if rq.command == 10 {
                    for index in 0..rq.c.len as usize {
                        let buffer = rq.c.buffers[index];
                        if buffer.size != 0
                            && (index >= rq.b.len as usize || rq.b.buffers[index].size == 0)
                        {
                            rs.c_out.buffers[rs.c_out.len as usize] = buffer;
                            rs.c_out.len += 1;
                        }
                    }
                }
                Ok(())
            }
            5 => runtime.start().map_err(audio_error),
            6 => runtime.stop().map_err(audio_error),
            7 => {
                let handle = cx
                    .kernel
                    .copy_readable_event(self.event)
                    .map_err(Error::Kernel)?;
                rs.copy.handles[0] = Handle(handle);
                rs.copy.len = 1;
                Ok(())
            }
            8 => runtime.set_time_limit(u32_arg(rq, 0)?).map_err(audio_error),
            9 => write_out(
                rs,
                &runtime.time_limit().map_err(audio_error)?.to_le_bytes(),
            ),
            12 => runtime
                .set_voice_drop(f32::from_bits(u32_arg(rq, 0)?))
                .map_err(audio_error),
            13 => write_out(
                rs,
                &runtime.voice_drop().map_err(audio_error)?.to_le_bytes(),
            ),
            14 => {
                crate::read_arg(rq, 0, 1)?;
                // Pools are attached/detached synchronously in RequestUpdate.
                Ok(())
            }
            _ => Err(Error::Unimplemented),
        }
    }
}

fn bounded_size(buffer: Buffer) -> Result<usize, Error> {
    let size = usize::try_from(buffer.size).map_err(|_| Error::ResourceLimit)?;
    if size > UPDATE_LIMIT {
        return Err(Error::Malformed("audren: update buffer exceeds limit"));
    }
    Ok(size)
}

pub(super) fn pick(a: &BufferList, b: &BufferList, index: usize) -> Buffer {
    let first = (index < a.len as usize)
        .then(|| a.buffers[index])
        .unwrap_or_default();
    if first.size != 0 {
        first
    } else {
        (index < b.len as usize)
            .then(|| b.buffers[index])
            .unwrap_or_default()
    }
}
