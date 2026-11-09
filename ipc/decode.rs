// HIPC/CMIF layout adapted from MacNativeGames ipc.c @ b75be8c (MIT).
// Copyright (c) 2026 MacNativeGames contributors. See LICENSE-MIT.
use crate::{Buffer, BufferList, Error, Handle, HipcKind, IPC_MAX_BUF, IPC_MSG_BYTES, Request};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DomainRequest {
    pub command: u8,
    pub object: u32,
    pub input_count: u8,
}

#[derive(Debug)]
pub struct Frame<'a> {
    pub request: Request<'a>,
    pub domain: Option<DomainRequest>,
}

pub(crate) struct Reader<'a> {
    pub bytes: &'a [u8],
    pub pos: usize,
}

impl<'a> Reader<'a> {
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], Error> {
        let end = self
            .pos
            .checked_add(n)
            .ok_or(Error::Malformed("offset overflow"))?;
        let data = self
            .bytes
            .get(self.pos..end)
            .ok_or(Error::Malformed("truncated message"))?;
        self.pos = end;
        Ok(data)
    }

    pub fn word(&mut self) -> Result<u32, Error> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
}

fn list_count(list: &mut BufferList, count: u32) -> Result<(), Error> {
    if count as usize > IPC_MAX_BUF {
        return Err(Error::Malformed("too many buffers"));
    }
    list.len = count as u8;
    Ok(())
}

/// Decode framing without dereferencing any guest buffer descriptors.
/// `domain` is session state, not a bit in the HIPC header.
pub fn parse_message(bytes: &[u8], domain: bool) -> Result<Frame<'_>, Error> {
    if bytes.len() > IPC_MSG_BYTES {
        return Err(Error::Malformed("message larger than IPC buffer"));
    }
    let mut r = Reader { bytes, pos: 0 };
    let h0 = r.word()?;
    let h1 = r.word()?;
    let kind = HipcKind::from_raw(h0 & 0xffff);
    let mut rq = Request {
        kind,
        command: 0,
        pid: None,
        copy: Default::default(),
        move_handles: Default::default(),
        x: Default::default(),
        a: Default::default(),
        b: Default::default(),
        w: Default::default(),
        c: Default::default(),
        data: &[],
    };
    list_count(&mut rq.x, (h0 >> 16) & 15)?;
    list_count(&mut rq.a, (h0 >> 20) & 15)?;
    list_count(&mut rq.b, (h0 >> 24) & 15)?;
    list_count(&mut rq.w, (h0 >> 28) & 15)?;
    if h1 >> 31 != 0 {
        let special = r.word()?;
        rq.copy.len = ((special >> 1) & 15) as u8;
        rq.move_handles.len = ((special >> 5) & 15) as u8;
        if rq.copy.len > 8 || rq.move_handles.len > 8 {
            return Err(Error::Malformed("too many handles"));
        }
        if special & 1 != 0 {
            let lo = r.word()? as u64;
            rq.pid = Some(lo | ((r.word()? as u64) << 32));
        }
        for list in [&mut rq.copy, &mut rq.move_handles] {
            for i in 0..list.len as usize {
                list.handles[i] = Handle(r.word()?);
            }
        }
    }
    for i in 0..rq.x.len as usize {
        let a = r.word()?;
        let b = r.word()?;
        rq.x.buffers[i] = Buffer {
            addr: b as u64 | (((a >> 12) & 15) as u64) << 32 | (((a >> 6) & 63) as u64) << 36,
            size: (a >> 16) as u64,
            index: a & 63,
        };
    }
    for list in [&mut rq.a, &mut rq.b, &mut rq.w] {
        for i in 0..list.len as usize {
            let size = r.word()?;
            let addr = r.word()?;
            let high = r.word()?;
            list.buffers[i] = Buffer {
                addr: addr as u64
                    | (((high >> 28) & 15) as u64) << 32
                    | (((high >> 2) & 0x3fffff) as u64) << 36,
                size: size as u64 | (((high >> 24) & 15) as u64) << 32,
                index: i as u32,
            };
        }
    }
    let raw_start = r.pos;
    let raw = r.take((h1 as usize & 0x3ff) * 4)?;
    let recv_mode = (h1 >> 10) & 15;
    list_count(
        &mut rq.c,
        if recv_mode == 2 {
            1
        } else {
            recv_mode.saturating_sub(2)
        },
    )?;
    for i in 0..rq.c.len as usize {
        let lo = r.word()?;
        let hi = r.word()?;
        rq.c.buffers[i] = Buffer {
            addr: lo as u64 | ((hi & 0xffff) as u64) << 32,
            size: (hi >> 16) as u64,
            index: i as u32,
        };
    }
    for list in [&rq.x, &rq.a, &rq.b, &rq.w, &rq.c] {
        for buffer in &list.buffers[..list.len as usize] {
            if (buffer.addr == 0 && buffer.size != 0)
                || buffer
                    .addr
                    .checked_add(buffer.size)
                    .map_or(true, |end| end > memory::ADDRESS_LIMIT)
            {
                return Err(Error::Malformed("buffer outside guest address space"));
            }
        }
    }
    if matches!(kind, HipcKind::Close | HipcKind::TipcClose) {
        return Ok(Frame {
            request: rq,
            domain: None,
        });
    }
    if let HipcKind::Tipc(command) = kind {
        rq.command = command - 16;
        rq.data = raw;
        return Ok(Frame {
            request: rq,
            domain: None,
        });
    }
    if !matches!(
        kind,
        HipcKind::Request
            | HipcKind::RequestWithContext
            | HipcKind::Control
            | HipcKind::ControlWithContext
    ) {
        return Err(Error::UnsupportedMessage(kind.raw()));
    }
    let padding = (16 - raw_start % 16) % 16;
    let mut p = Reader {
        bytes: raw,
        pos: padding,
    };
    let is_domain = domain && matches!(kind, HipcKind::Request | HipcKind::RequestWithContext);
    let domain_request = if is_domain {
        let header = p.take(16)?;
        let size = u16::from_le_bytes(header[2..4].try_into().unwrap()) as usize;
        let info = DomainRequest {
            command: header[0],
            input_count: header[1],
            object: u32::from_le_bytes(header[4..8].try_into().unwrap()),
        };
        let payload = p.take(size)?;
        p.take(info.input_count as usize * 4)?;
        p = Reader {
            bytes: payload,
            pos: 0,
        };
        if info.command == 2 {
            return Ok(Frame {
                request: rq,
                domain: Some(info),
            });
        }
        if info.command != 1 {
            return Err(Error::Malformed("unknown domain command"));
        }
        Some(info)
    } else {
        None
    };
    if p.word()? != 0x49434653 {
        return Err(Error::Malformed("invalid CMIF magic"));
    }
    let version = p.word()?;
    if version > 1 {
        return Err(Error::Malformed("unsupported CMIF version"));
    }
    rq.command = p.word()?;
    p.word()?; // Context token.
    rq.data = &p.bytes[p.pos..];
    Ok(Frame {
        request: rq,
        domain: domain_request,
    })
}
