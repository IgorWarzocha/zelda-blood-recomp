//! One mutable recorder per original SDK command-buffer incarnation.
use super::{Buffer, DeviceRef};
use crate::{fault::BootFault, graphics::fault};

pub(crate) struct Recorder {
    pub(super) buffer: Option<Buffer>,
    pub(super) counts: Counts,
}

impl Recorder {
    pub(super) fn new(device: DeviceRef) -> Self {
        Self {
            buffer: Some(Buffer::new(device)),
            counts: Counts::default(),
        }
    }

    pub(super) fn buffer(&mut self, address: u64) -> Result<&mut Buffer, BootFault> {
        self.buffer
            .as_mut()
            .ok_or_else(|| fault(("retired NVN command buffer", address)))
    }

    pub(in crate::graphics) fn note_local(&mut self, waited: bool) {
        self.counts.local_calls += 1;
        self.counts.local_waits += u64::from(waited);
    }

    pub(super) fn note_native(&mut self, waited: bool) {
        self.counts.native_calls += 1;
        self.counts.native_waits += u64::from(waited);
    }
}

#[derive(Default)]
pub(in crate::graphics::guest_commands) struct Counts {
    local_calls: u64,
    local_waits: u64,
    native_calls: u64,
    native_waits: u64,
}

impl Counts {
    pub(in crate::graphics::guest_commands) fn include(&mut self, other: Self) {
        self.local_calls += other.local_calls;
        self.local_waits += other.local_waits;
        self.native_calls += other.native_calls;
        self.native_waits += other.native_waits;
    }
}

impl std::fmt::Display for Counts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "local_calls={} local_waits={} native_buffer_calls={} native_buffer_waits={}",
            self.local_calls, self.local_waits, self.native_calls, self.native_waits,
        )
    }
}
