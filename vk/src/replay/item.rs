use crate::event::{SignalMode, WaitMode};
use crate::ids::GuestTicket;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReplayPhase {
    Idle,
    /// Stopped at an unmet event or a GPU command list. Other queues may record.
    Stopped,
    Recording,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ReplayOp {
    Draw(u32),
    Dispatch {
        x: u32,
        y: u32,
        z: u32,
    },
    Signal {
        event: u64,
        mode: SignalMode,
        value: u32,
    },
    Wait {
        event: u64,
        mode: WaitMode,
        value: u32,
    },
    Sample2d {
        image: u64,
        level: u32,
        layer: u32,
    },
    GpuWritten(u64),
    Call,
    Jump,
}

#[derive(Clone, Debug)]
pub struct Submission {
    pub queue: u64,
    pub waits: Vec<GuestTicket>,
    pub handles: Vec<Vec<ReplayOp>>,
    pub uniform_bytes: u64,
    pub has_uniforms: bool,
    pub capture_epoch: u64,
}

impl Submission {
    pub fn new(queue: u64, handles: Vec<Vec<ReplayOp>>) -> Self {
        Self {
            queue,
            handles,
            waits: Vec::new(),
            uniform_bytes: 0,
            has_uniforms: false,
            capture_epoch: 0,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Kind {
    Submit,
    Present,
    Release,
    WriteBack,
}

#[derive(Clone, Debug)]
pub(crate) struct Item {
    pub(crate) kind: Kind,
    pub(crate) queue: Option<usize>,
    pub(crate) next: Option<usize>,
    pub(crate) queue_next: Option<usize>,
    pub(crate) ticket: u64,
    pub(crate) order: u64,
    pub(crate) submit_no: u64,
    pub(crate) waits: Vec<u64>,
    pub(crate) handles: Vec<Vec<ReplayOp>>,
    pub(crate) handle: usize,
    pub(crate) op: usize,
    pub(crate) physical: u64,
    pub(crate) uniform_bytes: u64,
    pub(crate) has_uniforms: bool,
    pub(crate) capture_epoch: u64,
    pub(crate) alive: bool,
    pub(crate) release_id: u64,
}

impl Item {
    pub(crate) fn normalize(&mut self) {
        while self.handle < self.handles.len() && self.op >= self.handles[self.handle].len() {
            self.handle += 1;
            self.op = 0;
        }
    }

    pub(crate) fn finished(&self) -> bool {
        self.handle >= self.handles.len()
    }

    pub(crate) fn current(&self) -> Option<ReplayOp> {
        self.handles.get(self.handle)?.get(self.op).copied()
    }
}

#[derive(Debug)]
pub(crate) struct Queue {
    pub(crate) identity: u64,
    pub(crate) head: Option<usize>,
    pub(crate) tail: Option<usize>,
}
