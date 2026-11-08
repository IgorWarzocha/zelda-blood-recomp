//! One pass of the replay thread.
//!
//! A pass records a single prefix, or suspends on the GPU list at the cursor.
//! It does not wait for that list before selecting another queue.

use crate::channel::{ListRead, Scheduler};
use crate::completion::Timeline;
use crate::error::Error;
use crate::image::{DeviceCaps, ImageStore};
use crate::record::{Call, Recorder};

use super::finish;
use super::item::Kind;
use super::prefix;
use super::ready;
use super::Replay;
use super::ReplayOp;

const PASS_LIMIT: u32 = 4096;

pub(crate) fn pump_ready(
    replay: &mut Replay,
    timeline: &mut Timeline,
    recorder: &mut Recorder,
    channels: &mut Scheduler,
    images: &ImageStore,
    caps: &DeviceCaps,
    mut gpu: Option<&mut crate::gpu::Session>,
) -> Result<u32, Error> {
    let mut ran = 0;
    loop {
        if !pump_one(
            replay,
            timeline,
            recorder,
            channels,
            images,
            caps,
            gpu.as_deref_mut(),
        )? {
            break;
        }
        ran += 1;
        if ran > PASS_LIMIT {
            return Err(Error::Spin);
        }
    }
    Ok(ran)
}

fn pump_one(
    replay: &mut Replay,
    timeline: &mut Timeline,
    recorder: &mut Recorder,
    channels: &mut Scheduler,
    images: &ImageStore,
    caps: &DeviceCaps,
    gpu: Option<&mut crate::gpu::Session>,
) -> Result<bool, Error> {
    let Some(index) = ready::first_ready(replay, timeline.done(), channels) else {
        replay.stalled = replay.live > 0;
        return Ok(false);
    };
    replay.stalled = false;
    let progressed = match replay.items[index].kind {
        Kind::Submit => run_submit(
            replay, timeline, recorder, channels, images, caps, gpu, index,
        )?,
        Kind::Present => finish::present(replay, timeline, gpu, index)?,
        Kind::Release | Kind::WriteBack => {
            finish::retire(replay, index)?;
            true
        }
    };
    if !progressed {
        return Err(Error::Spin);
    }
    Ok(true)
}

fn run_submit(
    replay: &mut Replay,
    timeline: &mut Timeline,
    recorder: &mut Recorder,
    channels: &mut Scheduler,
    images: &ImageStore,
    caps: &DeviceCaps,
    gpu: Option<&mut crate::gpu::Session>,
    index: usize,
) -> Result<bool, Error> {
    replay.items[index].normalize();
    if replay.items[index].finished() && replay.items[index].physical != 0 {
        finish::retire(replay, index)?;
        return Ok(true);
    }
    let started_wait = consume_wait(replay, timeline, index)?;
    if let Some(ReplayOp::GpuWritten(list)) = replay.items[index].current() {
        return run_gpu_list(replay, timeline, recorder, channels, gpu, index, list);
    }
    let handles = replay.items[index].handles.clone();
    let prefix = prefix::peek(
        &handles,
        replay.items[index].handle,
        replay.items[index].op,
        images,
        caps,
    )?;
    let empty = prefix.calls.is_empty() && prefix.finished && replay.items[index].physical == 0;
    if prefix.calls.is_empty() && !empty {
        return Ok(started_wait);
    }
    finish::commit(replay, timeline, recorder, gpu, index, prefix)?;
    Ok(true)
}

fn consume_wait(replay: &mut Replay, timeline: &Timeline, index: usize) -> Result<bool, Error> {
    let Some(ReplayOp::Wait { event, mode, value }) = replay.items[index].current() else {
        return Ok(false);
    };
    let (met, cpu_epoch) = replay.events.met(event, mode, value, timeline.done());
    if !met {
        return Err(Error::Spin);
    }
    if replay.items[index].has_uniforms && cpu_epoch > replay.items[index].capture_epoch {
        replay.items[index].capture_epoch = replay.events.epoch();
        replay.resume_captures += 1;
    }
    replay.items[index].op += 1;
    replay.items[index].normalize();
    Ok(true)
}

fn run_gpu_list(
    replay: &mut Replay,
    timeline: &mut Timeline,
    recorder: &mut Recorder,
    channels: &mut Scheduler,
    gpu: Option<&mut crate::gpu::Session>,
    index: usize,
    list: u64,
) -> Result<bool, Error> {
    let queue = queue_identity(replay, index);
    match channels.read_list(queue, list) {
        ListRead::Pending { .. } => Ok(true),
        ListRead::Words(words) => {
            replay.items[index].op += 1;
            replay.items[index].normalize();
            let finished = replay.items[index].finished();
            finish::record(
                replay,
                timeline,
                recorder,
                gpu,
                index,
                vec![Call::Words(words)],
                Vec::new(),
            )?;
            if finished {
                finish::retire(replay, index)?;
            }
            Ok(true)
        }
    }
}

fn queue_identity(replay: &Replay, index: usize) -> u64 {
    replay.items[index]
        .queue
        .map(|queue| replay.queues[queue].identity)
        .unwrap_or(0)
}
