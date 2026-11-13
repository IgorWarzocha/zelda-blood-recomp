//! In-progress host recording for one guest command buffer.
//!
//! Records live in this buffer until `EndRecording` publishes a copy. The
//! copy's lifetime belongs to [`crate::recording::Recordings`].

use super::memory::{
    CONTROL_PER_RECORDING, MIN_COMMAND_MEMORY, MIN_CONTROL_MEMORY, MemoryKind, MemoryRequest,
};
use crate::record::{Body, COMMAND_BUFFER_MAGIC, CommandHandle, Error, GuestAddr, encoded_len};
use crate::recording::Recordings;

/// In-progress host recording. Not an overlay of the guest object.
#[derive(Clone, Debug)]
pub struct CommandBuffer {
    pub(super) magic: u32,
    pub(super) texture_owners: crate::texture_lifetime::Owners,
    pub(super) texture_leases: crate::texture_lifetime::Leases,
    pub(super) device: GuestAddr,
    pub(super) recording: bool,
    pub(super) recording_mode: u32,
    pub(super) buffer_open: bool,
    pub(super) records: Vec<Body>,
    pub(super) buffer_bytes: u64,
    pub(super) hw_used: u64,
    /// `hw_used` after `Begin`, which has no hardware command memory.
    pub(super) hw_at_begin: u64,
    pub(super) command_size: u64,
    pub(super) control: Option<GuestAddr>,
    pub(super) control_size: u64,
    pub(super) control_used: u64,
    pub(super) callback: Option<GuestAddr>,
    pub(super) callback_data: Option<GuestAddr>,
    pub(super) command_callback: bool,
    pub(super) control_callback: bool,
}

impl Default for CommandBuffer {
    fn default() -> Self {
        Self::new()
    }
}

impl CommandBuffer {
    pub fn new() -> Self {
        Self {
            magic: 0,
            texture_owners: Default::default(),
            texture_leases: Default::default(),
            device: GuestAddr::new(0),
            recording: false,
            recording_mode: 0,
            buffer_open: false,
            records: Vec::new(),
            buffer_bytes: 0,
            hw_used: 0,
            hw_at_begin: 0,
            command_size: 0,
            control: None,
            control_size: 0,
            control_used: 0,
            callback: None,
            callback_data: None,
            command_callback: true,
            control_callback: true,
        }
    }

    /// Clears a previous host buffer. Copies already finished stay with their
    /// control memory; this does not free them.
    pub(crate) fn set_texture_owners(&mut self, owners: crate::texture_lifetime::Owners) {
        self.texture_leases = owners.records(&self.records);
        self.texture_owners = owners;
    }

    pub fn initialize(&mut self, device: GuestAddr) {
        let owners = self.texture_owners.clone();
        *self = Self::new();
        self.texture_owners = owners;
        self.magic = COMMAND_BUFFER_MAGIC;
        self.device = device;
    }

    /// Drops the host buffer. The recording flag and the finished handles
    /// stay: the C finalizer frees `seg` and leaves `recording` as it was.
    pub fn finalize(&mut self) {
        self.records.clear();
        self.texture_leases = Default::default();
        self.buffer_bytes = 0;
        self.buffer_open = false;
        self.magic = 0;
        self.command_callback = true;
        self.control_callback = true;
    }

    pub fn magic(&self) -> u32 {
        self.magic
    }

    pub fn device(&self) -> GuestAddr {
        self.device
    }

    pub fn is_recording(&self) -> bool {
        self.recording
    }

    pub fn recorded(&self) -> &[Body] {
        &self.records
    }

    /// Opens a recording. The callback runs only when no command memory has
    /// been added and the command callback is enabled, before the caller
    /// appends further records.
    pub fn begin_recording(&mut self, mut on_memory: impl FnMut(&mut Self, MemoryRequest)) {
        self.recording = true;
        self.records.clear();
        self.texture_leases = Default::default();
        self.buffer_bytes = 0;
        let begin = encoded_len(&Body::Begin);
        self.push_record(Body::Begin, None);
        self.hw_used -= begin;
        self.hw_at_begin = self.hw_used;
        self.capture_recording_mode();
        if self.command_size == 0 {
            self.memory_event(MemoryKind::Command, MIN_COMMAND_MEMORY, &mut on_memory);
        }
    }

    /// Flattens `Begin` … `End` into a copy. The callback runs first when no
    /// control memory is installed, so the memory it adds owns the copy.
    pub fn end_recording(
        &mut self,
        recordings: &Recordings,
        mut on_memory: impl FnMut(&mut Self, MemoryRequest),
    ) -> Result<CommandHandle, Error> {
        if !self.recording || !self.buffer_open {
            return Err(Error::NotRecording);
        }
        if self.control_size == 0 {
            self.memory_event(MemoryKind::Control, MIN_CONTROL_MEMORY, &mut on_memory);
        }
        let end = encoded_len(&Body::End);
        self.push_record(Body::End, None);
        self.hw_used -= end;
        self.recording = false;
        let (lo, hi) = self.control_span();
        let hardware = self.hw_used.wrapping_sub(self.hw_at_begin);
        let handle =
            recordings.publish_copy(lo, hi, self.records.clone(), self.buffer_bytes, hardware)?;
        self.control_used = self.control_used.wrapping_add(CONTROL_PER_RECORDING);
        Ok(handle)
    }

    pub fn emit(&mut self, body: Body) {
        self.push_record(body, None);
    }

    pub fn emit_with_hardware(&mut self, body: Body, hardware_bytes: u64) {
        self.push_record(body, Some(hardware_bytes));
    }

    pub(super) fn memory_event(
        &mut self,
        kind: MemoryKind,
        min_size: u64,
        on_memory: &mut impl FnMut(&mut Self, MemoryRequest),
    ) {
        let enabled = match kind {
            MemoryKind::Command => self.command_callback,
            MemoryKind::Control => self.control_callback,
        };
        if self.callback.is_none() || !enabled {
            return;
        }
        on_memory(self, MemoryRequest { kind, min_size });
    }

    pub(super) fn control_span(&self) -> (u64, u64) {
        let Some(control) = self.control else {
            return (0, 0);
        };
        let offset = if self.control_used < self.control_size {
            self.control_used
        } else {
            0
        };
        let lo = control.value().wrapping_add(offset);
        (lo, lo.wrapping_add(1))
    }

    pub(super) fn push_record(&mut self, body: Body, hardware: Option<u64>) {
        let size = encoded_len(&body);
        self.texture_leases
            .extend_records(&self.texture_owners, std::slice::from_ref(&body));
        self.records.push(body);
        self.buffer_bytes += size;
        self.hw_used += size;
        self.buffer_open = true;
        if let Some(hardware) = hardware {
            self.hw_used -= size;
            self.hw_used += hardware;
        }
    }
}
