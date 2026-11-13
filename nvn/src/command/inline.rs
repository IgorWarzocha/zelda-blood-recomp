//! `CallCommands` and `CopyCommands` copy the callee's body into the caller.
//!
//! The callee may be released before the caller is submitted, so the finished
//! caller holds the records themselves. An empty callee still counts as used.
//! Command memory follows the hardware counter, not that host copy: a call
//! adds none (it lives in control memory) and a copy adds the size
//! `GetCommandMemoryUsed` reported for the callee.

use super::CommandBuffer;
use crate::record::{CommandHandle, Error, encoded_len};
use crate::recording::Recordings;

impl CommandBuffer {
    pub fn call_commands(
        &mut self,
        recordings: &Recordings,
        handles: &[CommandHandle],
    ) -> Result<(), Error> {
        self.inline_handles(recordings, handles, true)
    }

    pub fn copy_commands(
        &mut self,
        recordings: &Recordings,
        handles: &[CommandHandle],
    ) -> Result<(), Error> {
        self.inline_handles(recordings, handles, false)
    }

    fn inline_handles(
        &mut self,
        recordings: &Recordings,
        handles: &[CommandHandle],
        call: bool,
    ) -> Result<(), Error> {
        for handle in handles {
            let (body, hardware) = recordings.inline_body(*handle)?;
            if !call {
                self.hw_used += hardware;
            }
            if body.is_empty() {
                continue;
            }
            let bytes: u64 = body.iter().map(encoded_len).sum();
            self.texture_leases
                .extend_records(&self.texture_owners, &body);
            self.records.extend(body);
            self.buffer_bytes += bytes;
            self.buffer_open = true;
        }
        Ok(())
    }
}
