//! Native SDK mode is command-buffer state, including outside a recording.
use super::CommandBuffer;
use crate::record::{BindState, BindStateKind, Body};

impl CommandBuffer {
    pub(crate) fn set_recording_mode(&mut self, mode: u32) {
        self.recording_mode = mode;
        if self.recording {
            self.capture_recording_mode();
        }
    }

    pub(super) fn capture_recording_mode(&mut self) {
        let mut bytes = [0; 0x18];
        bytes[..4].copy_from_slice(&self.recording_mode.to_le_bytes());
        // SDK0x64c430 only stores the mode: this metadata has no hardware
        // command-memory cost. Finished/inline copies retain its engine scope.
        self.emit_with_hardware(
            Body::BindState(BindState {
                kind: BindStateKind::RecordingMode,
                bytes,
            }),
            0,
        );
    }
}
