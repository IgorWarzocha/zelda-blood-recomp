//! Submit preparation for a guest `QueueSubmitCommands`.
//!
//! Deferred operands are read here. A `WaitSync` waits until that ticket is
//! visible: the renderer submission does not carry NVN sync tickets, so
//! leaving the wait for later would drop the order.

use crate::record::{CommandHandle, Error as RecordError, GuestAddr, SyncState};
use crate::recording::{Recordings, SubmitIo};

use super::error::Error;
use super::load::{read_exact, read_u64s, GuestLoad};
use super::reach;

struct Io<'a> {
    load: &'a mut dyn GuestLoad,
    backend: &'a mut vk::Backend,
    renderer: Option<vk::Error>,
}

pub(crate) fn replay_handles(
    recordings: &Recordings,
    load: &mut dyn GuestLoad,
    backend: &mut vk::Backend,
    handles: &[CommandHandle],
) -> Result<Vec<CommandHandle>, Error> {
    let mut io = Io {
        load,
        backend,
        renderer: None,
    };
    match recordings.submit_prepare_async(handles, &mut io) {
        Ok(handles) => Ok(handles),
        Err(err) => match io.renderer {
            Some(renderer) => Err(Error::Renderer(renderer)),
            None => Err(Error::Recording(err)),
        },
    }
}

impl SubmitIo for Io<'_> {
    fn read_handles(&mut self, source: GuestAddr, count: usize) -> Result<Vec<u64>, RecordError> {
        read_u64s(self.load, source.value(), count).map_err(|_| RecordError::InvalidDeferred)
    }

    fn read_bytes(&mut self, source: GuestAddr, len: usize) -> Result<Vec<u8>, RecordError> {
        read_exact(self.load, source.value(), len).map_err(|_| RecordError::InvalidDeferred)
    }

    fn read_sync(&mut self, sync: GuestAddr) -> Result<SyncState, RecordError> {
        let bytes =
            read_exact(self.load, sync.value(), 16).map_err(|_| RecordError::InvalidSync)?;
        Ok(SyncState {
            magic: u32_at(&bytes, 0),
            fenced: u32_at(&bytes, 4),
            fence: u64_at(&bytes, 8),
        })
    }

    fn fence_done(&mut self) -> u64 {
        self.backend.fence_done().value()
    }

    fn wait_fence(&mut self, target: u64) -> Result<(), RecordError> {
        match reach::reach(self.backend, target) {
            Ok(()) => Ok(()),
            Err(Error::Renderer(err)) => {
                self.renderer = Some(err);
                Err(RecordError::FenceWait)
            }
            Err(_) => Err(RecordError::FenceWait),
        }
    }

    fn defer_wait(&mut self, _handles: &[CommandHandle], _target: u64) -> bool {
        false
    }
}

fn u32_at(bytes: &[u8], at: usize) -> u32 {
    let mut buf = [0u8; 4];
    buf.copy_from_slice(&bytes[at..at + 4]);
    u32::from_le_bytes(buf)
}

fn u64_at(bytes: &[u8], at: usize) -> u64 {
    let mut buf = [0u8; 8];
    buf.copy_from_slice(&bytes[at..at + 8]);
    u64::from_le_bytes(buf)
}
