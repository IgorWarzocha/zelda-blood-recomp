//! Who may run, and what a guest ticket means.
//!
//! `ticket_done` is one ticket's physical fence. The frontier walks tickets
//! from the oldest and stops at the first missing or unfinished fence.

use crate::channel::Scheduler;

use super::Replay;
use super::item::{Kind, ReplayPhase};

pub(crate) fn first_ready(replay: &Replay, done: u64, channels: &Scheduler) -> Option<usize> {
    let mut at = replay.head;
    while let Some(index) = at {
        if ready(replay, index, done, channels) {
            return Some(index);
        }
        at = replay.items[index].next;
    }
    None
}

pub(crate) fn ready(replay: &Replay, index: usize, done: u64, channels: &Scheduler) -> bool {
    let item = &replay.items[index];
    if !item.alive {
        return false;
    }
    let Some(queue) = item.queue else {
        return replay.head == Some(index);
    };
    if replay.queues[queue].head != Some(index) {
        return false;
    }
    if item.kind != Kind::Submit {
        return true;
    }
    if item
        .waits
        .iter()
        .any(|wait| !ticket_done(replay, *wait, done))
    {
        return false;
    }
    match item.current() {
        Some(super::ReplayOp::Wait { event, mode, value }) => {
            replay.events.met(event, mode, value, done).0
        }
        Some(super::ReplayOp::GpuWritten(list)) => {
            !channels.list_blocked(replay.queues[queue].identity, list)
        }
        _ => true,
    }
}

pub(crate) fn ticket_done(replay: &Replay, ticket: u64, done: u64) -> bool {
    if ticket == 0 {
        return true;
    }
    if ticket > replay.fence_next {
        return false;
    }
    match replay.fences.get(ticket as usize).copied() {
        Some(physical) if physical != 0 => physical <= done,
        _ => false,
    }
}

/// Oldest unfinished ticket. Later finished tickets do not fill a hole.
pub(crate) fn frontier(replay: &Replay, done: u64) -> u64 {
    let mut at = 0;
    while at < replay.fence_next {
        let physical = replay.fences.get((at + 1) as usize).copied().unwrap_or(0);
        if physical == 0 || physical > done {
            break;
        }
        at += 1;
    }
    at
}

/// Copies may be freed only through the oldest submit still queued.
pub(crate) fn replayed_submits(replay: &Replay) -> u64 {
    let mut done = replay.submits_seen;
    let mut at = replay.head;
    while let Some(index) = at {
        let item = &replay.items[index];
        if item.kind == Kind::Submit && item.submit_no > 0 && item.submit_no - 1 < done {
            done = item.submit_no - 1;
        }
        at = item.next;
    }
    done
}

pub(crate) fn contiguous(replay: &Replay) -> u64 {
    match replay.head {
        Some(index) => replay.items[index].order - 1,
        None => replay.items_queued,
    }
}

pub(crate) fn phase(
    replay: &Replay,
    identity: u64,
    done: u64,
    channels: &Scheduler,
) -> ReplayPhase {
    let Some(queue) = replay
        .queues
        .iter()
        .position(|queue| queue.identity == identity)
    else {
        return ReplayPhase::Idle;
    };
    let Some(head) = replay.queues[queue].head else {
        return ReplayPhase::Idle;
    };
    if ready(replay, head, done, channels) {
        ReplayPhase::Recording
    } else {
        ReplayPhase::Stopped
    }
}
