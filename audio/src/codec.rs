//! `nn::codec` VP9 and AV1 buffer decoders.
//!
//! OoT movies are AV1. The inherited VP9 path covers the other game's guide movies.
//! The guest demuxer stays in guest code. A submission with no reserved output buffer
//! answers [`NOT_READY`]. Pictures are NV12. No decoder library is called here.

use crate::Error;

pub const SLOTS: usize = 16;
pub const DECODERS: usize = 4;
pub const WAITERS: usize = 4;
pub const QUEUED: usize = 8;
/// `(result & 0x3fffff) - 0x1c2000 == 0x66f`. The game wrapper treats this as "try again".
pub const NOT_READY: u32 = 0x1c_266f;
/// Fence token: [`FENCE_TAG`] | decoder << 8 | buffer.
pub const FENCE_TAG: u32 = 0xc0de_0000;

pub const fn fence_token(decoder: u8, buffer: u8) -> u32 {
    FENCE_TAG | ((decoder as u32) << 8) | buffer as u32
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Kind {
    Vp9,
    Av1,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum SlotState {
    Free,
    Waiting,
    Filled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Slot {
    pub pool: u64,
    pub state: SlotState,
    pub sequence: u32,
    pub width: u16,
    pub height: u16,
    pub pts_ns: i64,
    pub end_of_stream: bool,
}

impl Slot {
    pub const FREE: Self = Self {
        pool: 0,
        state: SlotState::Free,
        sequence: 0,
        width: 0,
        height: 0,
        pts_ns: 0,
        end_of_stream: false,
    };
}

/// Compressed input waiting for an output reservation. The bytes themselves are not stored.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Packet {
    pub pts_ns: i64,
    pub end_of_stream: bool,
    pub size: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Phase {
    Unused,
    Live,
}

/// One guest `Vp9DecoderType` or `Av1DecoderType`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct VideoDecoder {
    pub key: u64,
    pub kind: Kind,
    pub phase: Phase,
    pub slots: [Slot; SLOTS],
}

impl VideoDecoder {
    pub const fn new(key: u64, kind: Kind) -> Self {
        Self {
            key,
            kind,
            phase: Phase::Unused,
            slots: [Slot::FREE; SLOTS],
        }
    }

    pub const fn init(self, width: u16, height: u16) -> Result<Self, Error> {
        let _size = (self.key, self.kind, width, height);
        Err(Error::Unimplemented)
    }

    pub const fn flush(self) -> Result<Self, Error> {
        let _key = self.key;
        Err(Error::Unimplemented)
    }

    pub const fn submit(self, packet: Packet) -> Result<(), Error> {
        let _packet = (self.key, packet.size, packet.pts_ns, packet.end_of_stream);
        Err(Error::Unimplemented)
    }

    pub const fn acquire(self) -> Result<u32, Error> {
        let _key = self.key;
        Err(Error::Unimplemented)
    }

    pub const fn release(self, buffer: u32) -> Result<(), Error> {
        let _buffer = (self.key, buffer);
        Err(Error::Unimplemented)
    }

    pub const fn read_nv12(self, slot: usize) -> Result<(), Error> {
        let _slot = (self.key, slot);
        Err(Error::Unimplemented)
    }
}

/// At most [`DECODERS`] live decoders. One lock covers decoder state and fence publication.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Registry {
    pub decoders: [Option<VideoDecoder>; DECODERS],
}

impl Registry {
    pub const fn new() -> Self {
        Self {
            decoders: [None; DECODERS],
        }
    }
}
