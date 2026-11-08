//! Guest memory and fences submit preparation reads.
//!
//! Operand reads and sync snapshots must not call back into the recording
//! table. [`SubmitIo::wait_fence`] may: the table lock is not held then, and a
//! nested asynchronous prepare is rejected.

use crate::record::{CommandHandle, Error, GuestAddr, SyncState};

/// What the command slice reads from the guest at submit time.
pub trait SubmitIo {
    fn read_handles(&mut self, source: GuestAddr, count: usize) -> Result<Vec<u64>, Error>;
    fn read_bytes(&mut self, source: GuestAddr, len: usize) -> Result<Vec<u8>, Error>;
    fn read_sync(&mut self, sync: GuestAddr) -> Result<SyncState, Error>;
    fn fence_done(&mut self) -> u64;
    /// Block until `target` is visible to the CPU, including completion callbacks.
    fn wait_fence(&mut self, target: u64) -> Result<(), Error>;
    /// `true` keeps the fence with the replay packet instead of waiting here.
    fn defer_wait(&mut self, handles: &[CommandHandle], target: u64) -> bool;
}
