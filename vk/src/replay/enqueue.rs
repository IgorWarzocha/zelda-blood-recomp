//! Admission to the replay queue.
//!
//! Uniform bytes and a second present wait only while some head can run.
//! Once every head is stopped, refusing the enqueue could deadlock the release
//! that would let replay move again.

use crate::error::Error;
use crate::ids::GuestTicket;

use super::Replay;
use super::item::{Item, Kind, Queue};

pub const UNIFORM_BUDGET: u64 = 64 << 20;

pub(crate) fn submit(
    replay: &mut Replay,
    queue: u64,
    waits: &[GuestTicket],
    handles: Vec<Vec<super::ReplayOp>>,
    uniform_bytes: u64,
    has_uniforms: bool,
    capture_epoch: u64,
) -> Result<u64, Error> {
    if over_budget(replay, uniform_bytes) {
        return Err(Error::UniformBudget);
    }
    let ticket = replay.fence_next + 1;
    if waits.iter().any(|wait| wait.value() >= ticket) {
        return Err(Error::Dependency);
    }
    replay.fence_next = ticket;
    grow_fences(replay, ticket);
    let order = next_order(replay);
    let submit_no = next_submit(replay);
    let index = push(
        replay,
        Item {
            kind: Kind::Submit,
            queue: None,
            next: None,
            queue_next: None,
            ticket,
            order,
            submit_no,
            waits: waits.iter().map(|wait| wait.value()).collect(),
            handles,
            handle: 0,
            op: 0,
            physical: 0,
            uniform_bytes,
            has_uniforms,
            capture_epoch,
            alive: true,
            release_id: 0,
        },
    );
    attach(replay, queue, index);
    replay.uniform_bytes += uniform_bytes;
    link(replay, index);
    Ok(ticket)
}

pub(crate) fn present(replay: &mut Replay, queue: u64) -> Result<u64, Error> {
    if replay.presents_done < replay.presents_queued && !replay.stalled {
        return Err(Error::FrameBound);
    }
    replay.presents_queued += 1;
    let ticket = replay.fence_next + 1;
    replay.fence_next = ticket;
    grow_fences(replay, ticket);
    let order = next_order(replay);
    let index = push(
        replay,
        Item {
            kind: Kind::Present,
            queue: None,
            next: None,
            queue_next: None,
            ticket,
            order,
            submit_no: 0,
            waits: Vec::new(),
            handles: Vec::new(),
            handle: 0,
            op: 0,
            physical: 0,
            uniform_bytes: 0,
            has_uniforms: false,
            capture_epoch: 0,
            alive: true,
            release_id: 0,
        },
    );
    attach(replay, queue, index);
    link(replay, index);
    Ok(ticket)
}

pub(crate) fn release(replay: &mut Replay, id: u64) -> Result<(), Error> {
    loose_item(replay, Kind::Release, id)
}

pub(crate) fn write_back(replay: &mut Replay, addr: u64) -> Result<(), Error> {
    loose_item(replay, Kind::WriteBack, addr)
}

fn loose_item(replay: &mut Replay, kind: Kind, id: u64) -> Result<(), Error> {
    let order = next_order(replay);
    let mut item = loose(id, order);
    item.kind = kind;
    let index = push(replay, item);
    link(replay, index);
    Ok(())
}

fn loose(id: u64, order: u64) -> Item {
    Item {
        kind: Kind::Release,
        queue: None,
        next: None,
        queue_next: None,
        ticket: 0,
        order,
        submit_no: 0,
        waits: Vec::new(),
        handles: Vec::new(),
        handle: 0,
        op: 0,
        physical: 0,
        uniform_bytes: 0,
        has_uniforms: false,
        capture_epoch: 0,
        alive: true,
        release_id: id,
    }
}

fn over_budget(replay: &Replay, bytes: u64) -> bool {
    bytes > 0
        && replay.uniform_bytes > 0
        && !replay.stalled
        && (replay.uniform_bytes >= UNIFORM_BUDGET || bytes > UNIFORM_BUDGET - replay.uniform_bytes)
}

fn next_order(replay: &mut Replay) -> u64 {
    replay.items_queued += 1;
    replay.items_queued
}

fn next_submit(replay: &mut Replay) -> u64 {
    replay.submits_seen += 1;
    replay.submits_seen
}

fn grow_fences(replay: &mut Replay, ticket: u64) {
    if replay.fences.len() <= ticket as usize {
        replay.fences.resize(ticket as usize + 1, 0);
    }
}

fn push(replay: &mut Replay, item: Item) -> usize {
    replay.items.push(item);
    replay.items.len() - 1
}

fn attach(replay: &mut Replay, identity: u64, index: usize) {
    let queue = queue_index(replay, identity);
    replay.items[index].queue = Some(queue);
    if let Some(tail) = replay.queues[queue].tail {
        replay.items[tail].queue_next = Some(index);
    } else {
        replay.queues[queue].head = Some(index);
    }
    replay.queues[queue].tail = Some(index);
}

fn queue_index(replay: &mut Replay, identity: u64) -> usize {
    if let Some(index) = replay
        .queues
        .iter()
        .position(|queue| queue.identity == identity)
    {
        return index;
    }
    replay.queues.push(Queue {
        identity,
        head: None,
        tail: None,
    });
    replay.queues.len() - 1
}

fn link(replay: &mut Replay, index: usize) {
    if let Some(tail) = replay.tail {
        replay.items[tail].next = Some(index);
    } else {
        replay.head = Some(index);
    }
    replay.tail = Some(index);
    replay.live += 1;
}
