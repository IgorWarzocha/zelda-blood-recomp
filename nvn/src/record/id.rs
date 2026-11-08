//! Guest addresses, recording handles, and the errors those operations return.

/// Failure of recording, copy lifetime, or submit preparation.
///
/// The C front end aborts the process for these. Callers here get the reason
/// and the copies already published stay as they were.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    /// `EndRecording` without an open host buffer.
    NotRecording,
    /// The handle was never recorded, or its control memory was added again.
    NotLive,
    /// `CallCommands` or `CopyCommands` was given a null handle.
    NullHandle,
    /// The byte stream is not one `Begin` … `End` copy, or it still contains a jump.
    Corrupt,
    /// Deferred-bind and `WaitSync` walks refuse a call chain deeper than 16.
    CallDepth,
    /// `WaitSync` snapshot was null, the wrong magic, or an unknown `fenced` value.
    InvalidSync,
    /// Deferred push was not a 4-byte multiple inside the 256-byte root table.
    InvalidDeferred,
    /// The producer fence did not become visible.
    FenceWait,
    /// Asynchronous preparation was re-entered while a visibility wait was still running.
    RecursivePrepare,
}

/// Guest address. On the current runtime these equal host addresses.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct GuestAddr(u64);

impl GuestAddr {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn value(self) -> u64 {
        self.0
    }
}

/// Host copy of one finished recording.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct CommandHandle(u64);

impl CommandHandle {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn value(self) -> u64 {
        self.0
    }
}

/// Texture initialization serial. Replay finds the host texture by this serial.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct TextureSerial(u64);

impl TextureSerial {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn value(self) -> u64 {
        self.0
    }
}

/// Program initialization serial. Replay finds the resolved program by this serial.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ProgramSerial(u64);

impl ProgramSerial {
    pub const fn new(value: u64) -> Self {
        Self(value)
    }

    pub const fn value(self) -> u64 {
        self.0
    }
}

/// Immediate value, or a guest source re-read on every submit.
///
/// Deferred binds keep the handles copied at record time in `captured` and
/// replace them when preparation reads `source`. Deferred pushes leave
/// `captured` zero until that read: the command stores the pointer only.
#[derive(Clone, Debug, PartialEq)]
pub enum Operand<T> {
    Immediate(T),
    Deferred { source: GuestAddr, captured: T },
}

pub const RECORD_ALIGN: u32 = 8;
pub const OP_COUNT: u32 = 56;
pub const VIRTUAL_POOL_PAGE: u64 = 0x1_0000;
pub const DESCRIPTOR_BYTES: u32 = 32;

pub const POOL_MAGIC: u32 = u32::from_le_bytes(*b"POOL");
pub const TEXTURE_MAGIC: u32 = u32::from_le_bytes(*b"TEX\0");
pub const SAMPLER_MAGIC: u32 = u32::from_le_bytes(*b"SMP\0");
pub const PROGRAM_MAGIC: u32 = u32::from_le_bytes(*b"PROG");
pub const WINDOW_MAGIC: u32 = u32::from_le_bytes(*b"WIND");
pub const COMMAND_BUFFER_MAGIC: u32 = u32::from_le_bytes(*b"CMDB");
/// Prefix magic of a live recording copy (`CMDCOPY`).
pub const COPY_MAGIC: u64 = u64::from_le_bytes(*b"CMDCOPY\0");

/// Offsets NVN 55 inline fast paths read in the guest command-buffer object.
/// The C recorder keeps the cursor and end from ever fitting, so those paths
/// fall through to the API.
pub const COMMAND_BUFFER_DIRTY_FLAG: usize = 0x10;
pub const COMMAND_BUFFER_INLINE_CURSOR: usize = 0x20;
pub const COMMAND_BUFFER_INLINE_END: usize = 0x28;

/// Combined texture/sampler handle: texture id in the low 20 bits, sampler id in the next 12.
pub const fn texture_index(handle: u64) -> u32 {
    (handle & 0x000f_ffff) as u32
}

pub const fn sampler_index(handle: u64) -> u32 {
    ((handle >> 20) & 0x0fff) as u32
}

/// Sync object as `QueueSubmitCommands` snapshots it. `magic` is [`SYNC_MAGIC`].
///
/// `fenced` is 0 before `QueueFenceSync`, 1 after a queue fence, and 3 after a
/// window acquire. Any other value is not a sync the command buffer can wait on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SyncState {
    pub magic: u32,
    pub fenced: u32,
    pub fence: u64,
}

/// `sync_t.magic` (`SYNC`).
pub const SYNC_MAGIC: u32 = u32::from_le_bytes(*b"SYNC");
