//! Events, counters, sync waits, and root-table pushes.

use super::{EventSignalMode, EventWaitMode, GuestAddr, Operand};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct JumpTarget {
    pub target: GuestAddr,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SignalEvent {
    pub storage: GuestAddr,
    pub mode: EventSignalMode,
    pub value: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WaitEvent {
    pub storage: GuestAddr,
    pub mode: EventWaitMode,
    pub value: u32,
}

impl WaitEvent {
    /// `GequalWrap` is a signed 32-bit delta. `Equal` is an exact match.
    pub const fn satisfied(self, value: u32) -> bool {
        match self.mode {
            EventWaitMode::GequalWrap => (value.wrapping_sub(self.value) as i32) >= 0,
            EventWaitMode::Equal => value == self.value,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ReportCounter {
    pub counter_type: u64,
    pub address: GuestAddr,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ResetCounter {
    pub counter_type: u64,
}

/// Root-table push into constant bank 24. `compute` selects the compute pipeline.
/// A deferred source is read into `words` on every submit; the record keeps the source.
#[derive(Clone, Debug, PartialEq)]
pub struct PushConstants {
    pub compute: bool,
    pub table: i32,
    pub offset: i32,
    pub bytes: i32,
    pub words: Operand<[u32; 64]>,
}

/// The sync object stays alive through submit preparation. Replay does not read it after that returns.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WaitSync {
    pub sync: GuestAddr,
}
