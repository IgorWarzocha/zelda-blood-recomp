//! Command and control memory the game adds. Command memory is only a usage
//! budget. Control memory owns finished copies.

use super::CommandBuffer;
use crate::record::GuestAddr;
use crate::recording::Recordings;

/// `NVN_DEVICE_INFO_COMMAND_BUFFER_MIN_COMMAND_SIZE`.
pub const MIN_COMMAND_MEMORY: u64 = 512;
/// `NVN_DEVICE_INFO_COMMAND_BUFFER_MIN_CONTROL_SIZE`.
pub const MIN_CONTROL_MEMORY: u64 = 256;
/// Control memory one recording is reported to consume.
pub const CONTROL_PER_RECORDING: u64 = 64;

/// Why the memory callback is running.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MemoryKind {
    Command,
    Control,
}

/// Callback the C runs from `BeginRecording` or `EndRecording` when the game
/// has not supplied that memory. `min_size` is what the driver asks for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct MemoryRequest {
    pub kind: MemoryKind,
    pub min_size: u64,
}

impl CommandBuffer {
    /// A host bridge must run this callback without holding its runtime lock,
    /// then finish the recording after the guest supplied control memory.
    pub fn missing_control_memory(&self) -> Option<MemoryRequest> {
        (self.control_size == 0 && self.callback.is_some() && self.control_callback).then_some(
            MemoryRequest {
                kind: MemoryKind::Control,
                min_size: MIN_CONTROL_MEMORY,
            },
        )
    }

    pub fn set_memory_callback(&mut self, callback: Option<GuestAddr>) {
        self.callback = callback;
    }

    pub fn set_memory_callback_data(&mut self, data: Option<GuestAddr>) {
        self.callback_data = data;
    }

    pub fn memory_callback(&self) -> Option<GuestAddr> {
        self.callback
    }

    pub fn memory_callback_data(&self) -> Option<GuestAddr> {
        self.callback_data
    }

    pub fn set_command_memory_callback_enabled(&mut self, enabled: bool) {
        self.command_callback = enabled;
    }

    pub fn set_control_memory_callback_enabled(&mut self, enabled: bool) {
        self.control_callback = enabled;
    }

    /// Accounting only. The pool base is not kept: nothing in this slice reads
    /// it. Passing new memory restarts current-pool usage. The open recording's
    /// hardware total is guest command memory, not this pool counter, so it stays.
    pub fn add_command_memory(&mut self, _pool_memory: Option<GuestAddr>, _offset: u64, size: u64) {
        self.command_size = size;
        self.hw_used = 0;
    }

    /// Charges one guest hardware command-memory amount to the current pool and
    /// to the open recording. Host record length is tracked separately.
    pub(super) fn charge_hardware(&mut self, hardware: u64) {
        self.hw_used += hardware;
        self.hw_recorded += hardware;
    }

    /// Replacing control memory retires every copy tagged inside
    /// `[memory, memory + size)`. A null address still releases that range,
    /// then records with no control memory, which the C never retires.
    pub fn add_control_memory(&mut self, recordings: &Recordings, memory: GuestAddr, size: u64) {
        let addr = memory.value();
        recordings.release_control(addr, addr.wrapping_add(size));
        self.control = if addr == 0 { None } else { Some(memory) };
        self.control_size = size;
        self.control_used = 0;
    }

    pub fn control_memory_size(&self) -> u64 {
        self.control_size
    }

    pub fn control_memory_used(&self) -> u64 {
        self.control_used.min(self.control_size)
    }

    pub fn control_memory_free(&self) -> u64 {
        self.control_size - self.control_memory_used()
    }

    pub fn command_memory_size(&self) -> u64 {
        self.command_size
    }

    pub fn command_memory_used(&self) -> u64 {
        self.hw_used.min(self.command_size)
    }

    pub fn command_memory_free(&self) -> u64 {
        self.command_size - self.command_memory_used()
    }
}
