/// Recoverable replay, record, and completion failures.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// The backend has shut down.
    ShutDown,
    /// A recorder or queue call does not match its phase.
    Phase,
    /// A submission still contains `Call` or `Jump`. Event splits need a flat copy.
    NotFlat,
    /// A queue wait is not an earlier guest ticket.
    Dependency,
    /// A second present would overlap more than one frame, and replay is not stalled.
    FrameBound,
    /// Queued uniform bytes would pass the one-frame budget, and replay is not stalled.
    UniformBudget,
    /// The recorder ring cannot take another packet until it drains.
    RingFull,
    /// One packet is larger than a quarter of the ring.
    PacketTooLarge,
    /// Shutdown cannot drain a queue that is still stopped.
    Blocked,
    /// The scheduler selected work and then made no progress.
    Spin,
    /// A sample named an image this backend has not created.
    Missing,
}
