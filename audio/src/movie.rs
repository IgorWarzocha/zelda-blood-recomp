//! Host `movie::Decoder` for VP9 buffer-mode movies.
//!
//! The guest demuxer stays in guest code. Configure, buffer exchange, decode,
//! and present pacing follow `ov_movie.c`. [`Movie::show`] supplies the I420
//! picture libvpx would return.

mod host;
mod io;
mod life;
mod pace;
mod worker;

pub use host::MovieHost;

pub const ENTRIES: usize = 20;
pub const MAX_MOVIES: usize = 16;
pub const INPUT_BUFFERS: usize = 4;
pub const OUTPUT_BUFFERS: usize = 8;
pub const TYPE_VP9: i32 = 3;
pub const MODE_BUFFER: i32 = 1;
pub const FORMAT_NV12: i32 = 4;
pub const FLAG_EOS: u32 = 4;

/// Vtable slots, constructor first.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Entry {
    Ctor = 0,
    D2 = 1,
    D0 = 2,
    Configure = 3,
    RegisterEvents = 4,
    GetOutputFormat = 5,
    Start = 6,
    Stop = 7,
    Reset = 8,
    Flush = 9,
    AcquireInput = 10,
    GetInput = 11,
    SendInput = 12,
    AcquireOutput = 13,
    GetOutput = 14,
    GetOutputSize = 15,
    ReleaseOutput = 16,
    GetLastError = 17,
    GetOutputMedia = 18,
    GetOutputBufferFormat = 19,
}

const _: () = assert!(Entry::GetOutputBufferFormat as u8 as usize + 1 == ENTRIES);

#[repr(i32)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Status {
    Ok = 0,
    Error = 0x1000,
    Null = 0x100b,
    NoOutput = 0x100e,
    NoInput = 0x1011,
    Unsupported = 0x2001,
    NotConfigured = 0x2002,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum ClientEvent {
    Input,
    Output,
    Format,
    Error,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Stats {
    pub frames: u64,
    pub decode_ns: u64,
    pub max_ns: u64,
    pub errors: u64,
    pub dropped: u64,
    pub handed: u64,
}

impl Stats {
    pub const fn zero() -> Self {
        Self {
            frames: 0,
            decode_ns: 0,
            max_ns: 0,
            errors: 0,
            dropped: 0,
            handed: 0,
        }
    }
}

/// Guest functions the decoder calls, plus the original entry points left to the library.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct GuestFns {
    pub signal_event: u64,
    pub buf_set_range: u64,
    pub buf_set_data: u64,
    pub buf_base: u64,
    pub buf_capacity: u64,
    pub md_find_int32: u64,
    pub md_find_string: u64,
    pub md_set_int32: u64,
    pub md_set_rect: u64,
    pub md_set_string: u64,
    pub vptr: u64,
    pub original: [u64; ENTRIES],
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Phase {
    Idle,
    Configured,
    Started,
    Stopped,
}

/// One host movie decoder. `guest` is the `movie::Decoder` object address.
///
/// [`Movie::show`] still supplies a picture directly. Otherwise the input bytes
/// are decoded with libvpx, which selects the host CPU path itself.
#[derive(Debug)]
pub struct Movie {
    pub guest: u64,
    pub phase: Phase,
    pub format: i32,
    pub width: i32,
    pub height: i32,
    pub last_error: Status,
    pub stats: Stats,
    pub(crate) configured: bool,
    pub(crate) started: bool,
    pub(crate) inputs: Vec<Vec<u8>>,
    pub(crate) free_inputs: Vec<i32>,
    pub(crate) pending: std::collections::VecDeque<Pending>,
    pub(crate) outputs: Vec<Vec<u8>>,
    pub(crate) output_bytes: Vec<i32>,
    pub(crate) held: Vec<bool>,
    pub(crate) decoded: std::collections::VecDeque<Ready>,
    pub(crate) ready: std::collections::VecDeque<Ready>,
    pub(crate) staged: std::collections::VecDeque<crate::picture::I420>,
    pub(crate) eos_in: bool,
    pub(crate) format_sent: bool,
    pub(crate) t0: u64,
    pub(crate) pts0: i64,
    /// Presentation time of the last frame handed or dropped. Valid while `t0` is set.
    pub(crate) last_pts: i64,
    pub(crate) vp9: Option<crate::vp9_decode::Engine>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Pending {
    pub index: i32,
    pub offset: i32,
    pub size: i32,
    pub time_us: i64,
    pub flags: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Ready {
    pub index: i32,
    pub flags: u32,
    pub time_us: i64,
}

impl Movie {
    pub fn new(guest: u64) -> Self {
        Self {
            guest,
            phase: Phase::Idle,
            format: FORMAT_NV12,
            width: 0,
            height: 0,
            last_error: Status::Ok,
            stats: Stats::zero(),
            configured: false,
            started: false,
            inputs: Vec::new(),
            free_inputs: Vec::new(),
            pending: std::collections::VecDeque::new(),
            outputs: Vec::new(),
            output_bytes: Vec::new(),
            held: Vec::new(),
            decoded: std::collections::VecDeque::new(),
            ready: std::collections::VecDeque::new(),
            staged: std::collections::VecDeque::new(),
            eos_in: false,
            format_sent: false,
            t0: 0,
            pts0: 0,
            last_pts: 0,
            vp9: None,
        }
    }

    pub const fn last_error(&self) -> Status {
        self.last_error
    }
    pub const fn stats(&self) -> Stats {
        self.stats
    }

    /// Picture `vpx_codec_get_frame` would show for the next input.
    pub fn show(&mut self, picture: crate::picture::I420) {
        self.staged.push_back(picture);
    }
}
