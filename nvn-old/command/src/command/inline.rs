//! Link immutable callee pages. Only CopyCommands charges their guest hardware bytes.
use super::CommandBuffer;
use crate::record::{CommandHandle, Error};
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
            let (pages, hardware) = recordings.linked_pages(*handle)?;
            if !call {
                self.charge_hardware(hardware);
            }
            self.encoder.link(&pages)?;
            self.buffer_open |= !pages.is_empty();
        }
        Ok(())
    }
}
