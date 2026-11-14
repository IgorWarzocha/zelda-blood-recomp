//! The existing audren update with owned input and deferred guest output.
use std::sync::Arc;

use audio::runtime::Runtime;

use crate::{Buffer, Error, Request, Response, ServiceContext, ServiceOutput, ServiceWork};

use super::{audio_error, renderer::pick};

const UPDATE_LIMIT: usize = 16 * 1024 * 1024;

pub(super) struct Update {
    runtime: Arc<Runtime>,
    input: Vec<u8>,
    output: Buffer,
    out_len: usize,
    perf_len: usize,
    response: Response,
}

impl Update {
    pub(super) fn prepare(
        runtime: Arc<Runtime>,
        rq: &Request<'_>,
        cx: &ServiceContext<'_>,
    ) -> Result<Self, Error> {
        let input = pick(&rq.a, &rq.x, 0);
        let output = pick(&rq.b, &rq.c, 0);
        let perf = pick(&rq.b, &rq.c, 1);
        if input.size == 0 || output.size == 0 {
            return Err(Error::Fatal("audren: update buffers missing"));
        }
        let input = cx.read_buffer(input, UPDATE_LIMIT)?;
        let out_len = bounded_size(output)?;
        let perf_len = bounded_size(perf)?;
        let mut response = Response::default();
        if rq.command == 10 {
            for index in 0..rq.c.len as usize {
                let buffer = rq.c.buffers[index];
                if buffer.size != 0 && (index >= rq.b.len as usize || rq.b.buffers[index].size == 0)
                {
                    response.c_out.buffers[response.c_out.len as usize] = buffer;
                    response.c_out.len += 1;
                }
            }
        }
        Ok(Self {
            runtime,
            input,
            output,
            out_len,
            perf_len,
            response,
        })
    }
}

impl ServiceWork for Update {
    fn execute(self: Box<Self>) -> Result<ServiceOutput, Error> {
        let mut bytes = vec![0; self.out_len];
        self.runtime
            .request_update(&self.input, &mut bytes, self.perf_len)
            .map_err(audio_error)?;
        Ok(ServiceOutput::new(self.response).write(self.output, bytes))
    }
}

fn bounded_size(buffer: Buffer) -> Result<usize, Error> {
    let size = usize::try_from(buffer.size).map_err(|_| Error::ResourceLimit)?;
    if size > UPDATE_LIMIT {
        return Err(Error::Malformed("audren: update buffer exceeds limit"));
    }
    Ok(size)
}
