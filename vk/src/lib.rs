//! Vulkan replay queue, command recording, and backend lifetime.
//!
//! Guest fence tickets and physical completion values are different domains.

#![forbid(unsafe_code)]

/// A named transition that this scaffold does not perform yet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    Unimplemented,
}

/// Opaque guest queue-fence ticket.
///
/// An exact wait may pass a higher ticket while an older queue is still stopped.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct GuestTicket(u64);

impl GuestTicket {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn value(self) -> u64 {
        self.0
    }
}

/// Physical completion value signalled by a recorded submission prefix.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct CompletionFence(u64);

impl CompletionFence {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn value(self) -> u64 {
        self.0
    }
}

/// Device allocation held for one recorded prefix.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Allocation(u64);

impl Allocation {
    pub const fn new(id: u64) -> Self {
        Self(id)
    }

    pub const fn id(self) -> u64 {
        self.0
    }
}

/// Immutable CPU capture taken before the submitting call returns.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Capture(u64);

impl Capture {
    pub const fn new(epoch: u64) -> Self {
        Self(epoch)
    }

    pub const fn epoch(self) -> u64 {
        self.0
    }
}

/// Completion-thread slot for one physical fence.
///
/// Callbacks for a fence run in add order, after callbacks for earlier fences.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Completion(CompletionFence);

impl Completion {
    pub const fn new(fence: CompletionFence) -> Self {
        Self(fence)
    }

    pub const fn fence(self) -> CompletionFence {
        self.0
    }
}

/// Allocation, capture, and completion ownership must stay defined together.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct PrefixOwned {
    allocation: Allocation,
    capture: Capture,
    completion: Completion,
}

impl PrefixOwned {
    pub const fn new(allocation: Allocation, capture: Capture, completion: Completion) -> Self {
        Self {
            allocation,
            capture,
            completion,
        }
    }

    pub const fn allocation(self) -> Allocation {
        self.allocation
    }

    pub const fn capture(self) -> Capture {
        self.capture
    }

    pub const fn completion(self) -> Completion {
        self.completion
    }
}

/// Work a replay queue can hold.
///
/// Only [`ReplayItemKind::Submit`] carries [`PrefixOwned`].
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ReplayItemKind {
    Submit,
    Present,
    Release,
    WriteBack,
}

/// One queued replay item.
///
/// `owned` is present for a submit and absent for present, release, and write-back.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct ReplayItem {
    kind: ReplayItemKind,
    ticket: GuestTicket,
    owned: Option<PrefixOwned>,
}

impl ReplayItem {
    pub const fn submit(ticket: GuestTicket, owned: PrefixOwned) -> Self {
        Self {
            kind: ReplayItemKind::Submit,
            ticket,
            owned: Some(owned),
        }
    }

    const fn bare(kind: ReplayItemKind, ticket: GuestTicket) -> Self {
        Self {
            kind,
            ticket,
            owned: None,
        }
    }

    pub const fn present(ticket: GuestTicket) -> Self {
        Self::bare(ReplayItemKind::Present, ticket)
    }

    pub const fn release(ticket: GuestTicket) -> Self {
        Self::bare(ReplayItemKind::Release, ticket)
    }

    pub const fn write_back(ticket: GuestTicket) -> Self {
        Self::bare(ReplayItemKind::WriteBack, ticket)
    }

    pub const fn kind(self) -> ReplayItemKind {
        self.kind
    }

    pub const fn ticket(self) -> GuestTicket {
        self.ticket
    }

    pub const fn owned(self) -> Option<PrefixOwned> {
        self.owned
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ReplayPhase {
    Idle,
    /// Stopped at an unmet event. Other queues may still record.
    Stopped,
    Recording,
}

/// NVN queue replay state. It carries from one submission to the next.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct ReplayQueue {
    identity: u64,
    phase: ReplayPhase,
}

impl ReplayQueue {
    pub const fn idle(identity: u64) -> Self {
        Self {
            identity,
            phase: ReplayPhase::Idle,
        }
    }

    pub const fn identity(self) -> u64 {
        self.identity
    }

    pub const fn phase(self) -> ReplayPhase {
        self.phase
    }

    pub const fn enqueue(self, item: ReplayItem) -> Result<GuestTicket, Error> {
        let _item = item;
        match self.phase {
            ReplayPhase::Idle | ReplayPhase::Stopped | ReplayPhase::Recording => {
                Err(Error::Unimplemented)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum RecordingPhase {
    Idle,
    /// Submitting thread has begun a command buffer. The recorder has not finished it.
    Open,
    Draining,
}

/// Recorder bracket around one command buffer (`rec_begin` through `rec_end`).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Recording {
    phase: RecordingPhase,
}

impl Recording {
    pub const fn idle() -> Self {
        Self {
            phase: RecordingPhase::Idle,
        }
    }

    pub const fn phase(self) -> RecordingPhase {
        self.phase
    }

    pub const fn begin(self) -> Result<Self, Error> {
        match self.phase {
            RecordingPhase::Idle | RecordingPhase::Open | RecordingPhase::Draining => {
                Err(Error::Unimplemented)
            }
        }
    }

    pub const fn end(self) -> Result<Self, Error> {
        match self.phase {
            RecordingPhase::Idle | RecordingPhase::Open | RecordingPhase::Draining => {
                Err(Error::Unimplemented)
            }
        }
    }

    pub const fn drain(self) -> Result<(), Error> {
        match self.phase {
            RecordingPhase::Idle | RecordingPhase::Open | RecordingPhase::Draining => {
                Err(Error::Unimplemented)
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum BackendPhase {
    Unstarted,
    Live,
    Stopped,
}

/// Backend lifetime. Replay and recording do not outlive it.
///
/// Shutdown order is queued presents, the completion thread, memory, then the device.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Backend {
    phase: BackendPhase,
    replay: ReplayQueue,
    recording: Recording,
}

impl Backend {
    pub const fn unstarted(queue_identity: u64) -> Self {
        Self {
            phase: BackendPhase::Unstarted,
            replay: ReplayQueue::idle(queue_identity),
            recording: Recording::idle(),
        }
    }

    pub const fn phase(self) -> BackendPhase {
        self.phase
    }

    pub const fn replay(self) -> ReplayQueue {
        self.replay
    }

    pub const fn recording(self) -> Recording {
        self.recording
    }

    pub const fn fence_done(self) -> Result<GuestTicket, Error> {
        match self.phase {
            BackendPhase::Unstarted | BackendPhase::Live | BackendPhase::Stopped => {
                Err(Error::Unimplemented)
            }
        }
    }

    pub const fn fence_wait(self, ticket: GuestTicket, timeout_ns: u64) -> Result<bool, Error> {
        let _wait = (ticket, timeout_ns);
        match self.phase {
            BackendPhase::Unstarted | BackendPhase::Live | BackendPhase::Stopped => {
                Err(Error::Unimplemented)
            }
        }
    }

    pub const fn shutdown(self) -> Result<(), Error> {
        let _owners = (self.replay.phase(), self.recording.phase());
        match self.phase {
            BackendPhase::Unstarted | BackendPhase::Live | BackendPhase::Stopped => {
                Err(Error::Unimplemented)
            }
        }
    }
}
