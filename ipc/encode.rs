// HIPC/CMIF layout adapted from MacNativeGames ipc.c @ b75be8c (MIT).
// Copyright (c) 2026 MacNativeGames contributors. See LICENSE-MIT.
use crate::{Error, IPC_MSG_BYTES, Response};

fn put(out: &mut [u8], pos: &mut usize, bytes: &[u8]) -> Result<(), Error> {
    let end = pos
        .checked_add(bytes.len())
        .ok_or(Error::Malformed("response overflow"))?;
    out.get_mut(*pos..end)
        .ok_or(Error::Malformed("response exceeds IPC buffer"))?
        .copy_from_slice(bytes);
    *pos = end;
    Ok(())
}

/// Encode atomically: invalid service output leaves the caller's buffer intact.
/// Domain replies carry object IDs instead of moved session handles.
pub fn encode_response(
    out: &mut [u8; IPC_MSG_BYTES],
    tipc: bool,
    response: &Response,
    domain_objects: Option<&[u32]>,
) -> Result<(), Error> {
    if response.copy.len > 8
        || response.move_handles.len > 8
        || response.c_out.len > 8
        || response.data_size > response.data.len()
        || domain_objects.is_some_and(|ids| ids.len() > 8)
    {
        return Err(Error::Malformed("invalid response counts"));
    }
    if tipc && domain_objects.is_some() {
        return Err(Error::Malformed("TIPC domain reply"));
    }
    let mut bytes = [0u8; IPC_MSG_BYTES];
    let mut pos = 8;
    let special = response.copy.len != 0 || response.move_handles.len != 0;
    if special {
        put(
            &mut bytes,
            &mut pos,
            &((response.copy.len as u32) << 1 | (response.move_handles.len as u32) << 5)
                .to_le_bytes(),
        )?;
        for list in [&response.copy, &response.move_handles] {
            for handle in &list.handles[..list.len as usize] {
                put(&mut bytes, &mut pos, &handle.0.to_le_bytes())?;
            }
        }
    }
    for buffer in &response.c_out.buffers[..response.c_out.len as usize] {
        if buffer.addr >> 42 != 0
            || buffer.size > 0xffff
            || buffer.index > 63
            || (buffer.addr == 0 && buffer.size != 0)
            || buffer
                .addr
                .checked_add(buffer.size)
                .map_or(true, |end| end > memory::ADDRESS_LIMIT)
        {
            return Err(Error::Malformed("pointer descriptor overflow"));
        }
        let word = buffer.index
            | (((buffer.addr >> 36) as u32 & 63) << 6)
            | (((buffer.addr >> 32) as u32 & 15) << 12)
            | (buffer.size as u32) << 16;
        put(&mut bytes, &mut pos, &word.to_le_bytes())?;
        put(&mut bytes, &mut pos, &(buffer.addr as u32).to_le_bytes())?;
    }
    let raw_start = pos;
    if !tipc {
        pos = (pos + 15) & !15;
    }
    if let Some(ids) = domain_objects {
        put(&mut bytes, &mut pos, &(ids.len() as u32).to_le_bytes())?;
        put(&mut bytes, &mut pos, &[0; 12])?;
    }
    if !tipc {
        put(&mut bytes, &mut pos, &0x4f434653u32.to_le_bytes())?;
        put(&mut bytes, &mut pos, &[0; 4])?;
    }
    put(&mut bytes, &mut pos, &response.result.0.to_le_bytes())?;
    if !tipc {
        put(&mut bytes, &mut pos, &[0; 4])?;
    }
    put(&mut bytes, &mut pos, &response.data[..response.data_size])?;
    pos = (pos + 3) & !3;
    if let Some(ids) = domain_objects {
        for id in ids {
            put(&mut bytes, &mut pos, &id.to_le_bytes())?;
        }
    }
    // CMIF reserves a further 16 bytes of alignment slack, like libnx.
    let end = pos + if tipc { 0 } else { 16 };
    if end > IPC_MSG_BYTES {
        return Err(Error::Malformed("response exceeds IPC buffer"));
    }
    let nwords = (end - raw_start) / 4;
    bytes[..4].copy_from_slice(&((response.c_out.len as u32) << 16).to_le_bytes());
    bytes[4..8]
        .copy_from_slice(&((nwords as u32) | if special { 1 << 31 } else { 0 }).to_le_bytes());
    *out = bytes;
    Ok(())
}
