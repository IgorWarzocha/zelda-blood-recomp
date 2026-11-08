//! Host `movie::Decoder` for VP9 buffer-mode movies.
//!
//! The guest demuxer stays in guest code. One worker thread per decoder decodes off the
//! game threads, and the presenting thread calls [`MovieHost::tick`] once per present.
//! Decoding, event signalling, and pacing are unimplemented.
//!
//! Entry order matches `movie_symbols` in `runtime/movie.h`.

use crate::Error;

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
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Movie {
    pub guest: u64,
    pub phase: Phase,
    pub width: i32,
    pub height: i32,
    pub last_error: Status,
    pub stats: Stats,
}

impl Movie {
    pub const fn new(guest: u64) -> Self {
        Self {
            guest,
            phase: Phase::Idle,
            width: 0,
            height: 0,
            last_error: Status::Ok,
            stats: Stats::zero(),
        }
    }

    pub const fn last_error(self) -> Status {
        self.last_error
    }

    pub const fn stats(self) -> Stats {
        self.stats
    }

    pub const fn configure(self) -> Result<Self, Error> {
        match self.phase {
            Phase::Idle | Phase::Configured | Phase::Started | Phase::Stopped => {
                Err(Error::Unimplemented)
            }
        }
    }

    pub const fn register_events(self, events: u64) -> Result<Self, Error> {
        let _events = events;
        match self.phase {
            Phase::Idle | Phase::Configured | Phase::Started | Phase::Stopped => {
                Err(Error::Unimplemented)
            }
        }
    }

    pub const fn start(self) -> Result<Self, Error> {
        match self.phase {
            Phase::Idle | Phase::Configured | Phase::Started | Phase::Stopped => {
                Err(Error::Unimplemented)
            }
        }
    }

    pub const fn stop(self) -> Result<Self, Error> {
        match self.phase {
            Phase::Idle | Phase::Configured | Phase::Started | Phase::Stopped => {
                Err(Error::Unimplemented)
            }
        }
    }

    pub const fn reset(self) -> Result<Self, Error> {
        match self.phase {
            Phase::Idle | Phase::Configured | Phase::Started | Phase::Stopped => {
                Err(Error::Unimplemented)
            }
        }
    }

    pub const fn flush(self) -> Result<Self, Error> {
        match self.phase {
            Phase::Idle | Phase::Configured | Phase::Started | Phase::Stopped => {
                Err(Error::Unimplemented)
            }
        }
    }

    pub const fn acquire_input(self) -> Result<i32, Error> {
        let _guest = self.guest;
        Err(Error::Unimplemented)
    }

    pub const fn send_input(
        self,
        index: i32,
        size: i32,
        time_us: i64,
        flags: u32,
    ) -> Result<(), Error> {
        let _packet = (self.guest, index, size, time_us, flags);
        Err(Error::Unimplemented)
    }

    pub const fn acquire_output(self) -> Result<i32, Error> {
        let _guest = self.guest;
        Err(Error::Unimplemented)
    }

    pub const fn release_output(self, index: i32) -> Result<(), Error> {
        let _index = (self.guest, index);
        Err(Error::Unimplemented)
    }
}

/// Process-wide movie hooks. The presenting guest supplies `now_ns` to [`MovieHost::tick`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MovieHost {
    pace: bool,
    guest: Option<GuestFns>,
}

impl MovieHost {
    pub const fn new() -> Self {
        Self {
            pace: true,
            guest: None,
        }
    }

    pub const fn pace(self) -> bool {
        self.pace
    }

    pub fn set_pace(&mut self, on: bool) {
        self.pace = on;
    }

    pub fn set_guest(&mut self, guest: GuestFns) {
        self.guest = Some(guest);
    }

    pub fn guest(&self) -> Option<&GuestFns> {
        self.guest.as_ref()
    }

    /// Hand over at most one due frame per present. Dropping and signalling are unimplemented.
    pub fn tick(&self, now_ns: u64) -> Result<(), Error> {
        let _now = (self.pace, self.guest.is_some(), now_ns);
        Err(Error::Unimplemented)
    }

    pub fn stats(&self, guest_object: u64) -> Result<Stats, Error> {
        let _object = (guest_object, self.guest.is_some());
        Err(Error::Unimplemented)
    }

    pub fn quiet(&self, guest_object: u64) -> Result<bool, Error> {
        let _object = (guest_object, self.guest.is_some());
        Err(Error::Unimplemented)
    }
}
