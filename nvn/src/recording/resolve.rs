//! Walk a copy for `WaitSync`, then read deferred binds and pushes.
//!
//! A call names another handle and is followed, up to a depth of 16. A jump
//! addresses a host record pointer this table does not keep, so it is rejected.
//! The guest source stays on the record and is read again on the next submit.

use std::collections::HashMap;

use super::io::SubmitIo;
use super::table::{Recordings, Snap};
use crate::record::{
    BindHandles, Body, CommandHandle, Error, GuestAddr, Operand, PushConstants, SYNC_MAGIC,
};

pub(super) enum WaitSink<'a> {
    Block,
    Collect(&'a mut Vec<u64>),
}

pub(super) fn walk_live(
    recordings: &Recordings,
    handle: CommandHandle,
    depth: i32,
    io: &mut impl SubmitIo,
    submission: &[CommandHandle],
) -> Result<(), Error> {
    let records = recordings.clone_records(handle)?;
    for record in &records {
        match record {
            Body::End => return Ok(()),
            Body::Jump(_) => return Err(Error::Corrupt),
            Body::Call(call) => {
                if depth >= 16 {
                    return Err(Error::CallDepth);
                }
                walk_live(
                    recordings,
                    CommandHandle::new(call.target.value()),
                    depth + 1,
                    io,
                    submission,
                )?;
            }
            Body::WaitSync(wait) => one_wait(wait.sync, io, WaitSink::Block, submission)?,
            _ => {}
        }
    }
    Err(Error::Corrupt)
}

pub(super) fn walk_snap(
    snap: &HashMap<u64, Snap>,
    id: u64,
    depth: i32,
    io: &mut impl SubmitIo,
    waits: &mut Vec<u64>,
    submission: &[CommandHandle],
) -> Result<(), Error> {
    let records = snap.get(&id).ok_or(Error::NotLive)?.records.clone();
    for record in &records {
        match record {
            Body::End => return Ok(()),
            Body::Jump(_) => return Err(Error::Corrupt),
            Body::Call(call) => {
                if depth >= 16 {
                    return Err(Error::CallDepth);
                }
                walk_snap(snap, call.target.value(), depth + 1, io, waits, submission)?;
            }
            Body::WaitSync(wait) => one_wait(wait.sync, io, WaitSink::Collect(waits), submission)?,
            _ => {}
        }
    }
    Err(Error::Corrupt)
}

pub(super) fn resolve(
    recordings: &Recordings,
    handle: CommandHandle,
    depth: i32,
    io: &mut impl SubmitIo,
    stack: &mut Vec<u64>,
) -> Result<i32, Error> {
    let id = handle.value();
    if stack.contains(&id) {
        return Err(Error::Corrupt);
    }
    stack.push(id);
    let result = resolve_records(recordings, handle, depth, io, stack);
    stack.pop();
    result
}

fn resolve_records(
    recordings: &Recordings,
    handle: CommandHandle,
    depth: i32,
    io: &mut impl SubmitIo,
    stack: &mut Vec<u64>,
) -> Result<i32, Error> {
    let mut records = recordings.clone_records(handle)?;
    let mut deferred_count = 0;
    let mut ended = false;
    for record in &mut records {
        match record {
            Body::End => {
                ended = true;
                break;
            }
            Body::Jump(_) => return Err(Error::Corrupt),
            Body::Call(call) => {
                if depth >= 16 {
                    return Err(Error::CallDepth);
                }
                deferred_count += resolve(
                    recordings,
                    CommandHandle::new(call.target.value()),
                    depth + 1,
                    io,
                    stack,
                )?;
            }
            Body::PushConst(push) => deferred_count += resolve_push(push, io)?,
            Body::BindTex(bind) | Body::BindImg(bind) | Body::BindSamp(bind) => {
                deferred_count += resolve_handles(bind, io)?;
            }
            _ => {}
        }
    }
    if !ended {
        return Err(Error::Corrupt);
    }
    recordings.write_records(handle, records)?;
    Ok(deferred_count)
}

fn one_wait(
    sync: GuestAddr,
    io: &mut impl SubmitIo,
    mut collect: WaitSink<'_>,
    submission: &[CommandHandle],
) -> Result<(), Error> {
    if sync.value() == 0 {
        return Err(Error::InvalidSync);
    }
    let snapshot = io.read_sync(sync)?;
    if snapshot.magic != SYNC_MAGIC || !matches!(snapshot.fenced, 0 | 1 | 3) {
        return Err(Error::InvalidSync);
    }
    let value = if snapshot.fenced == 0 {
        0
    } else {
        snapshot.fence
    };
    if value == 0 || io.defer_wait(submission, value) {
        return Ok(());
    }
    if io.fence_done() >= value {
        return Ok(());
    }
    match &mut collect {
        WaitSink::Collect(waits) => {
            if !waits.contains(&value) {
                waits.push(value);
            }
            Ok(())
        }
        WaitSink::Block => io.wait_fence(value),
    }
}

fn resolve_push(push: &mut PushConstants, io: &mut impl SubmitIo) -> Result<i32, Error> {
    let Operand::Deferred { source, captured } = &mut push.words else {
        return Ok(0);
    };
    let bytes = push.bytes;
    if bytes <= 0 || bytes > 256 || bytes % 4 != 0 {
        return Err(Error::InvalidDeferred);
    }
    let raw = io.read_bytes(*source, bytes as usize)?;
    if raw.len() != bytes as usize {
        return Err(Error::InvalidDeferred);
    }
    store_words(captured, &raw);
    Ok(1)
}

fn resolve_handles(bind: &mut BindHandles, io: &mut impl SubmitIo) -> Result<i32, Error> {
    let Operand::Deferred { source, captured } = &mut bind.handles else {
        return Ok(0);
    };
    if bind.count <= 0 || bind.count > 32 {
        return Ok(0);
    }
    let count = bind.count as usize;
    let values = io.read_handles(*source, count)?;
    if values.len() != count {
        return Err(Error::InvalidDeferred);
    }
    captured[..count].copy_from_slice(&values);
    Ok(1)
}

fn store_words(words: &mut [u32; 64], bytes: &[u8]) {
    for (index, chunk) in bytes.chunks_exact(4).enumerate() {
        if index >= words.len() {
            break;
        }
        let mut buf = [0u8; 4];
        buf.copy_from_slice(chunk);
        words[index] = u32::from_le_bytes(buf);
    }
}
