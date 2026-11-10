//! Horizon lm packet sink. Packets are copied from guest memory before decoding.

use crate::{Error, Request, Response, Service, ServiceContext, read_arg};
use std::io::Write;

#[derive(Debug)]
pub(super) struct LogService;

impl Service for LogService {
    fn dispatch(
        &mut self,
        rq: &Request<'_>,
        rs: &mut Response,
        cx: &mut ServiceContext<'_>,
    ) -> Result<(), Error> {
        if rq.command != 0 {
            return Err(Error::Unimplemented);
        }
        let pid = u64::from_le_bytes(read_arg(rq, 0, 8)?.try_into().unwrap());
        let handle = cx.export(
            "lm::ILogger",
            Box::new(Logger {
                pid,
                destination: 1,
            }),
        )?;
        rs.move_handles.handles[0] = handle;
        rs.move_handles.len = 1;
        Ok(())
    }
}

#[derive(Debug)]
struct Logger {
    pid: u64,
    destination: u32,
}

impl Service for Logger {
    fn dispatch(
        &mut self,
        rq: &Request<'_>,
        _: &mut Response,
        cx: &mut ServiceContext<'_>,
    ) -> Result<(), Error> {
        match rq.command {
            0 => {
                let buffer = match (rq.a.len, rq.x.len) {
                    (1, 0) => rq.a.buffers[0],
                    (0, 1) => rq.x.buffers[0],
                    (1, 1) if rq.a.buffers[0].size == 0 => rq.x.buffers[0],
                    (1, 1) if rq.x.buffers[0].size == 0 => rq.a.buffers[0],
                    _ => return Err(Error::Malformed("lm: expected one packet buffer")),
                };
                let packet = cx.read_buffer(buffer, 1024 * 1024)?;
                log_packet(self.pid, &packet, self.destination != 0)
            }
            1 => {
                let destination = u32::from_le_bytes(read_arg(rq, 0, 4)?.try_into().unwrap());
                // The host sinks device logging to stderr; no debug-manager sink exists.
                if destination & !3 != 0 {
                    return Err(Error::Malformed("lm: unsupported log destination"));
                }
                self.destination = destination;
                Ok(())
            }
            _ => Err(Error::Unimplemented),
        }
    }
}

fn log_packet(pid: u64, bytes: &[u8], enabled: bool) -> Result<(), Error> {
    if bytes.len() < 24 {
        return Err(Error::Malformed("lm: truncated packet header"));
    }
    let size = u32::from_le_bytes(bytes[20..24].try_into().unwrap()) as usize;
    if size != bytes.len() - 24 {
        return Err(Error::Malformed("lm: packet size mismatch"));
    }
    let flags = u16::from_le_bytes(bytes[16..18].try_into().unwrap());
    if flags & !7 != 0 {
        return Err(Error::Malformed("lm: unknown packet flags"));
    }
    let mut payload = &bytes[24..];
    let mut text = Vec::new();
    while !payload.is_empty() {
        let key = varint(&mut payload)?;
        let length = usize::try_from(varint(&mut payload)?).map_err(|_| Error::ResourceLimit)?;
        if length > payload.len() {
            return Err(Error::Malformed("lm: truncated chunk"));
        }
        if key == 2 {
            text.extend_from_slice(&payload[..length]);
        }
        payload = &payload[length..];
    }
    // Preserve actual text bytes (including non-UTF8); stderr failure is a host failure.
    if enabled && !text.is_empty() {
        let mut stderr = std::io::stderr().lock();
        write!(stderr, "[guest lm pid={pid:#x} severity={}] ", bytes[18])
            .and_then(|_| stderr.write_all(&text))
            .and_then(|_| stderr.flush())
            .map_err(|_| Error::Fatal("lm: stderr write failed"))?;
    }
    Ok(())
}

fn varint(bytes: &mut &[u8]) -> Result<u64, Error> {
    let mut value = 0u64;
    for shift in (0..70).step_by(7) {
        let (&byte, rest) = bytes
            .split_first()
            .ok_or(Error::Malformed("lm: truncated varint"))?;
        *bytes = rest;
        if shift == 63 && byte > 1 {
            return Err(Error::Malformed("lm: overflowing varint"));
        }
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(Error::Malformed("lm: overflowing varint"))
}
