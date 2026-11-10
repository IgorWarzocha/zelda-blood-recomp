//! Which records the renderer executes.
//!
//! Event signals and event waits become replay operations. `Begin`
//! and `End` are framing. `Call` and `Jump` are rejected: a finished copy
//! inlines them, and the renderer refuses a recording that still has either.
//! Other records fail explicitly. Dropping binding state or replacing game
//! draws with demonstration geometry is not replay.

use crate::record::{Body, EventSignalMode, EventWaitMode, Op};

use super::error::Error;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ReplayList {
    pub ops: Vec<vk::ReplayOp>,
    pub unreplayed: Vec<Op>,
}

enum Step {
    Frame,
    Op(vk::ReplayOp),
}

pub(crate) fn translate(records: &[Body]) -> Result<ReplayList, Error> {
    let mut ops = Vec::new();
    let unreplayed = Vec::new();
    for record in records {
        match step(record)? {
            Step::Frame => {}
            Step::Op(op) => ops.push(op),
        }
    }
    Ok(ReplayList { ops, unreplayed })
}

fn step(body: &Body) -> Result<Step, Error> {
    match body {
        Body::Begin | Body::End => Ok(Step::Frame),
        Body::Call(_) | Body::Jump(_) => Err(Error::NotFlat),
        Body::SignalEvent(signal) => Ok(Step::Op(vk::ReplayOp::Signal {
            event: signal.storage.value(),
            mode: signal_mode(signal.mode),
            value: signal.value,
        })),
        Body::WaitEvent(wait) => Ok(Step::Op(vk::ReplayOp::Wait {
            event: wait.storage.value(),
            mode: wait_mode(wait.mode),
            value: wait.value,
        })),
        other => Err(Error::Unsupported(other.op())),
    }
}

fn signal_mode(mode: EventSignalMode) -> vk::SignalMode {
    match mode {
        EventSignalMode::Write => vk::SignalMode::Write,
        EventSignalMode::Add => vk::SignalMode::Add,
    }
}

fn wait_mode(mode: EventWaitMode) -> vk::WaitMode {
    match mode {
        EventWaitMode::Equal => vk::WaitMode::Equal,
        EventWaitMode::GequalWrap => vk::WaitMode::GequalWrap,
    }
}
