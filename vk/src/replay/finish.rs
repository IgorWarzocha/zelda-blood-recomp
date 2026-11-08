//! Publish one prefix and retire a finished item.
//!
//! The physical fence is reserved before the recorder ends the buffer, and it
//! is issued only after that end. The guest ticket stores the last prefix.

use crate::completion::{Effect, Timeline};
use crate::error::Error;
use crate::record::{Call, Recorder};

use super::item::Kind;
use super::prefix::Prefix;
use super::Replay;

pub(crate) fn commit(
    replay: &mut Replay,
    timeline: &mut Timeline,
    recorder: &mut Recorder,
    gpu: Option<&mut crate::gpu::Session>,
    index: usize,
    prefix: Prefix,
) -> Result<(), Error> {
    let finished = prefix.finished;
    replay.items[index].handle = prefix.handle;
    replay.items[index].op = prefix.op;
    record(
        replay,
        timeline,
        recorder,
        gpu,
        index,
        prefix.calls,
        prefix.effects,
    )?;
    if finished {
        retire(replay, index)?;
    }
    Ok(())
}

pub(crate) fn record(
    replay: &mut Replay,
    timeline: &mut Timeline,
    recorder: &mut Recorder,
    gpu: Option<&mut crate::gpu::Session>,
    index: usize,
    calls: Vec<Call>,
    mut effects: Vec<Effect>,
) -> Result<(), Error> {
    let fence = timeline.reserve();
    for effect in &mut effects {
        if let Effect::Event { producer, .. } = effect {
            *producer = fence;
        }
    }
    let cb = recorder.begin()?;
    for call in &calls {
        recorder.record(cb, call.clone())?;
    }
    recorder.end_command_buffer(cb, 0)?;
    if let Some(gpu) = gpu {
        gpu.execute(&calls, fence)?;
    }
    for effect in effects {
        for due in timeline.push(fence, effect) {
            replay.apply_effect(&due);
        }
    }
    timeline.publish(fence);
    replay.items[index].physical = fence;
    Ok(())
}

pub(crate) fn present(
    replay: &mut Replay,
    timeline: &mut Timeline,
    gpu: Option<&mut crate::gpu::Session>,
    index: usize,
) -> Result<bool, Error> {
    let fence = timeline.reserve();
    if let Some(gpu) = gpu {
        gpu.frame(fence)?;
    }
    timeline.publish(fence);
    replay.items[index].physical = fence;
    retire(replay, index)?;
    Ok(true)
}

pub(crate) fn retire(replay: &mut Replay, index: usize) -> Result<(), Error> {
    if !replay.items[index].alive {
        return Ok(());
    }
    let ticket = replay.items[index].ticket;
    let physical = replay.items[index].physical;
    if ticket != 0 && physical == 0 {
        return Err(Error::Phase);
    }
    if ticket != 0 {
        replay.fences[ticket as usize] = physical;
    }
    match replay.items[index].kind {
        Kind::Submit => replay.uniform_bytes -= replay.items[index].uniform_bytes,
        Kind::Present => replay.presents_done += 1,
        Kind::Release | Kind::WriteBack => replay.releases_done += 1,
    }
    unlink_queue(replay, index);
    unlink_global(replay, index);
    replay.items[index].alive = false;
    replay.live -= 1;
    Ok(())
}

fn unlink_queue(replay: &mut Replay, index: usize) {
    let Some(queue) = replay.items[index].queue else {
        return;
    };
    if replay.queues[queue].head != Some(index) {
        return;
    }
    let next = replay.items[index].queue_next;
    replay.queues[queue].head = next;
    if next.is_none() {
        replay.queues[queue].tail = None;
    }
}

fn unlink_global(replay: &mut Replay, index: usize) {
    let next: Option<usize> = replay.items[index].next;
    let mut previous: Option<usize> = None;
    let mut at: Option<usize> = replay.head;
    while let Some(current) = at {
        if current == index {
            match previous {
                Some(earlier) => replay.items[earlier].next = next,
                None => replay.head = next,
            }
            break;
        }
        previous = Some(current);
        at = replay.items[current].next;
    }
    if replay.tail != Some(index) {
        return;
    }
    replay.tail = replay.head;
    while let Some(current) = replay.tail {
        match replay.items[current].next {
            Some(following) => replay.tail = Some(following),
            None => break,
        }
    }
}
