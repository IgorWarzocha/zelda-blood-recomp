//! Which records the renderer executes.
//!
//! Draws, event signals, and event waits become replay operations. `Begin`
//! and `End` are framing. `Call` and `Jump` are rejected: a finished copy
//! inlines them, and the renderer refuses a recording that still has either.
//! Other records stay visible as work this renderer does not execute yet.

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
    Gap(Op),
}

pub(crate) fn translate(records: &[Body]) -> Result<ReplayList, Error> {
    let mut ops = Vec::new();
    let mut unreplayed = Vec::new();
    for record in records {
        match step(record)? {
            Step::Frame => {}
            Step::Op(op) => ops.push(op),
            Step::Gap(op) => unreplayed.push(op),
        }
    }
    Ok(ReplayList { ops, unreplayed })
}

fn step(body: &Body) -> Result<Step, Error> {
    match body {
        Body::Begin | Body::End => Ok(Step::Frame),
        Body::Call(_) | Body::Jump(_) => Err(Error::NotFlat),
        Body::Draw(draw) => Ok(Step::Op(vk::ReplayOp::Draw(count(draw.count)?))),
        Body::DrawIdx(draw) => Ok(Step::Op(vk::ReplayOp::Draw(count(draw.count)?))),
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
        other => Ok(Step::Gap(other.op())),
    }
}

fn count(value: i32) -> Result<u32, Error> {
    u32::try_from(value).map_err(|_| Error::BadArgument)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::record::{Barrier, Draw, GuestAddr, JumpTarget};

    #[test]
    fn a_draw_is_replayed_and_a_barrier_is_reported() {
        let list = translate(&[
            Body::Begin,
            Body::Barrier(Barrier { bits: 1 }),
            Body::Draw(Draw {
                primitive: 4,
                first: 0,
                count: 3,
                base_instance: 0,
                instances: 1,
            }),
            Body::End,
        ])
        .unwrap();
        assert_eq!(list.ops, vec![vk::ReplayOp::Draw(3)]);
        assert_eq!(list.unreplayed, vec![Op::Barrier]);
    }

    #[test]
    fn a_jump_and_a_negative_draw_do_not_become_replay_ops() {
        let jump = Body::Jump(JumpTarget {
            target: GuestAddr::new(1),
        });
        assert_eq!(translate(&[jump]), Err(Error::NotFlat));
        let draw = Body::Draw(Draw {
            primitive: 4,
            first: 0,
            count: -1,
            base_instance: 0,
            instances: 1,
        });
        assert_eq!(translate(&[draw]), Err(Error::BadArgument));
    }
}
