//! Host command buffer for one guest `NVNcommandBuffer`.
//!
//! Records are appended in host memory. The game's command memory is only an
//! accounting budget (`nvn_api_cmd.c`): several recordings can share it.
//! Finished copies are owned by [`crate::recording::Recordings`] and stay
//! alive until that control range is added again.
//!
//! `emit` keeps the record's own size in the hardware-usage counter, which is
//! what the C recorder does when it does not call `hw_fix`. Maxwell sizes the
//! game observes are: vertex attributes 68, vertex streams `4 * (16 + n)`,
//! vertex buffers `24 * n`, a uniform or storage bind 20, draw elements 48,
//! base-vertex and instanced draws 44, pushes `4 * (words + 2)`, and
//! `WaitSync` 0. Handle binds use `16 + 4n`, or `16 + 8n` for images and
//! separate handles; a single image or separate bind uses 24.
//! [`CommandBuffer::emit_with_hardware`] applies one of those sizes.
//! Deferred uniform and storage binds are not deferred: the C records them
//! immediately.

use crate::record::{
    encoded_len, BindHandles, Body, CommandHandle, Error, GuestAddr, Operand, PushConstants,
    WaitSync, COMMAND_BUFFER_MAGIC,
};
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BindKind {
    Texture,
    Image,
    Sampler,
}

/// In-progress host recording. Not an overlay of the guest object.
#[derive(Clone, Debug)]
pub struct CommandBuffer {
    magic: u32,
    device: GuestAddr,
    recording: bool,
    buffer_open: bool,
    records: Vec<Body>,
    buffer_bytes: u64,
    hw_used: u64,
    command_size: u64,
    control: Option<GuestAddr>,
    control_size: u64,
    control_used: u64,
    callback: Option<GuestAddr>,
    callback_data: Option<GuestAddr>,
    command_callback: bool,
    control_callback: bool,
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
            device: GuestAddr::new(0),
            recording: false,
            buffer_open: false,
            records: Vec::new(),
            buffer_bytes: 0,
            hw_used: 0,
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
    pub fn initialize(&mut self, device: GuestAddr) {
        *self = Self::new();
        self.magic = COMMAND_BUFFER_MAGIC;
        self.device = device;
    }

    /// Drops the host buffer. The recording flag and the finished handles
    /// stay: the C finalizer frees `seg` and leaves `recording` as it was.
    pub fn finalize(&mut self) {
        self.records.clear();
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
    /// it. Passing new memory restarts the usage counters.
    pub fn add_command_memory(&mut self, _pool_memory: Option<GuestAddr>, _offset: u64, size: u64) {
        self.command_size = size;
        self.hw_used = 0;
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

    /// Opens a recording. The callback runs only when no command memory has
    /// been added and the command callback is enabled, before the caller
    /// appends further records.
    pub fn begin_recording(&mut self, mut on_memory: impl FnMut(&mut Self, MemoryRequest)) {
        self.recording = true;
        self.records.clear();
        self.buffer_bytes = 0;
        let begin = encoded_len(&Body::Begin);
        self.push_record(Body::Begin, None);
        self.hw_used -= begin;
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
        let handle = recordings.publish_copy(lo, hi, self.records.clone(), self.buffer_bytes)?;
        self.control_used = self.control_used.wrapping_add(CONTROL_PER_RECORDING);
        Ok(handle)
    }

    pub fn call_commands(
        &mut self,
        recordings: &Recordings,
        handles: &[CommandHandle],
    ) -> Result<(), Error> {
        self.inline_handles(recordings, handles)
    }

    pub fn copy_commands(
        &mut self,
        recordings: &Recordings,
        handles: &[CommandHandle],
    ) -> Result<(), Error> {
        self.inline_handles(recordings, handles)
    }

    pub fn emit(&mut self, body: Body) {
        self.push_record(body, None);
    }

    pub fn emit_with_hardware(&mut self, body: Body, hardware_bytes: u64) {
        self.push_record(body, Some(hardware_bytes));
    }

    pub fn wait_sync(&mut self, sync: GuestAddr) {
        self.push_record(Body::WaitSync(WaitSync { sync }), Some(0));
    }

    pub fn push_constants(&mut self, compute: bool, table: i32, offset: i32, data: &[u8]) {
        let bytes = u32::try_from(data.len()).unwrap_or(u32::MAX);
        self.push(compute, table, offset, bytes, None, data);
    }

    /// Stores `source` and the byte count. The bytes at `source` are not read
    /// until submit preparation.
    pub fn push_constants_deferred(
        &mut self,
        compute: bool,
        table: i32,
        offset: i32,
        source: GuestAddr,
        bytes: u32,
    ) {
        self.push(compute, table, offset, bytes, Some(source), &[]);
    }

    pub fn bind_texture(&mut self, stage: i32, index: i32, handle: u64) {
        self.bind_one(BindKind::Texture, stage, index, handle, 0);
    }

    pub fn bind_image(&mut self, stage: i32, index: i32, handle: u64) {
        self.bind_one(BindKind::Image, stage, index, handle, 24);
    }

    pub fn bind_separate_texture(&mut self, stage: i32, index: i32, handle: u64) {
        self.bind_one(BindKind::Texture, stage, index, handle, 24);
    }

    pub fn bind_separate_sampler(&mut self, stage: i32, index: i32, handle: u64) {
        self.bind_one(BindKind::Sampler, stage, index, handle, 24);
    }

    pub fn bind_textures(&mut self, stage: i32, first: i32, handles: &[u64]) {
        self.bind_array(BindKind::Texture, stage, first, handles, None, false);
    }

    pub fn bind_textures_deferred(
        &mut self,
        stage: i32,
        first: i32,
        source: GuestAddr,
        handles: &[u64],
    ) {
        self.bind_array(
            BindKind::Texture,
            stage,
            first,
            handles,
            Some(source),
            false,
        );
    }

    pub fn bind_images(&mut self, stage: i32, first: i32, handles: &[u64]) {
        self.bind_array(BindKind::Image, stage, first, handles, None, true);
    }

    pub fn bind_images_deferred(
        &mut self,
        stage: i32,
        first: i32,
        source: GuestAddr,
        handles: &[u64],
    ) {
        self.bind_array(BindKind::Image, stage, first, handles, Some(source), true);
    }

    pub fn bind_separate_textures(&mut self, stage: i32, first: i32, handles: &[u64]) {
        self.bind_array(BindKind::Texture, stage, first, handles, None, true);
    }

    pub fn bind_separate_textures_deferred(
        &mut self,
        stage: i32,
        first: i32,
        source: GuestAddr,
        handles: &[u64],
    ) {
        self.bind_array(BindKind::Texture, stage, first, handles, Some(source), true);
    }

    pub fn bind_separate_samplers(&mut self, stage: i32, first: i32, handles: &[u64]) {
        self.bind_array(BindKind::Sampler, stage, first, handles, None, true);
    }

    pub fn bind_separate_samplers_deferred(
        &mut self,
        stage: i32,
        first: i32,
        source: GuestAddr,
        handles: &[u64],
    ) {
        self.bind_array(BindKind::Sampler, stage, first, handles, Some(source), true);
    }

    fn memory_event(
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

    fn control_span(&self) -> (u64, u64) {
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

    fn inline_handles(
        &mut self,
        recordings: &Recordings,
        handles: &[CommandHandle],
    ) -> Result<(), Error> {
        for handle in handles {
            let body = recordings.inline_body(*handle)?;
            if body.is_empty() {
                continue;
            }
            let bytes: u64 = body.iter().map(encoded_len).sum();
            self.records.extend(body);
            self.buffer_bytes += bytes;
            self.hw_used += bytes;
            self.buffer_open = true;
        }
        Ok(())
    }

    fn push(
        &mut self,
        compute: bool,
        table: i32,
        mut offset: i32,
        mut bytes: u32,
        source: Option<GuestAddr>,
        data: &[u8],
    ) {
        let table = table & 7;
        if source.is_some() {
            offset = i32::from(offset as u8);
        }
        if bytes > 0x100 {
            bytes = 0x100;
        }
        if bytes < 4 {
            return;
        }
        let end = u64::from(offset as u32) + u64::from(bytes);
        if offset < 0 || end > 0x100 || (offset & 3) != 0 {
            return;
        }
        let words_n = (bytes / 4) as usize;
        let stored = (words_n * 4) as i32;
        let mut words = [0u32; 64];
        let operand = if let Some(source) = source {
            Operand::Deferred {
                source,
                captured: words,
            }
        } else {
            store_words(&mut words, &data[..stored as usize]);
            Operand::Immediate(words)
        };
        self.push_record(
            Body::PushConst(PushConstants {
                compute,
                table,
                offset,
                bytes: stored,
                words: operand,
            }),
            Some(4 * (words_n as u64 + 2)),
        );
    }

    fn bind_one(&mut self, kind: BindKind, stage: i32, index: i32, handle: u64, hw_bytes: u64) {
        let hw = if hw_bytes == 0 { 20 } else { hw_bytes };
        self.write_bind(kind, stage, index, &[handle], None, hw);
    }

    fn bind_array(
        &mut self,
        kind: BindKind,
        stage: i32,
        first: i32,
        handles: &[u64],
        source: Option<GuestAddr>,
        wide: bool,
    ) {
        if handles.len() > 32 {
            return;
        }
        let hw = if wide {
            16 + 8 * handles.len() as u64
        } else {
            16 + 4 * handles.len() as u64
        };
        self.write_bind(kind, stage, first, handles, source, hw);
    }

    fn write_bind(
        &mut self,
        kind: BindKind,
        stage: i32,
        first: i32,
        handles: &[u64],
        source: Option<GuestAddr>,
        hardware: u64,
    ) {
        let mut stored = [0u64; 32];
        stored[..handles.len()].copy_from_slice(handles);
        let operand = match source {
            Some(source) => Operand::Deferred {
                source,
                captured: stored,
            },
            None => Operand::Immediate(stored),
        };
        let bind = BindHandles {
            stage,
            first,
            count: handles.len() as i32,
            handles: operand,
        };
        let body = match kind {
            BindKind::Texture => Body::BindTex(bind),
            BindKind::Image => Body::BindImg(bind),
            BindKind::Sampler => Body::BindSamp(bind),
        };
        self.push_record(body, Some(hardware));
    }

    fn push_record(&mut self, body: Body, hardware: Option<u64>) {
        let size = encoded_len(&body);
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

fn store_words(words: &mut [u32; 64], bytes: &[u8]) {
    for (index, chunk) in bytes.chunks_exact(4).enumerate() {
        let mut buf = [0u8; 4];
        buf.copy_from_slice(chunk);
        words[index] = u32::from_le_bytes(buf);
    }
}
