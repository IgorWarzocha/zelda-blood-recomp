//! `nn::codec` VP9 and AV1 buffer decoders.
//!
//! OoT movies are AV1. The guest demuxer stays in guest code. Submit, acquire,
//! and NV12 reads follow `ov_codec.c`. VP9 pictures come from libvpx. AV1
//! pictures come from libavcodec.

pub use crate::codec_pixels::Pixels;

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

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Slot {
    pub pool: u64,
    pub state: SlotState,
    pub sequence: u32,
    pub width: u16,
    pub height: u16,
    pub pts_ns: i64,
    pub end_of_stream: bool,
    /// Published pixels are immutable. Cloning a slot retains its exact
    /// picture and metadata after the caller releases decoder state.
    pub nv12: Pixels,
}

impl Slot {
    pub fn empty() -> Self {
        Self {
            pool: 0,
            state: SlotState::Free,
            sequence: 0,
            width: 0,
            height: 0,
            pts_ns: 0,
            end_of_stream: false,
            nv12: Vec::new().into(),
        }
    }
}

/// Compressed input waiting for an output reservation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Packet {
    pub pts_ns: i64,
    pub end_of_stream: bool,
    pub data: Vec<u8>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Phase {
    Unused,
    Live,
}

/// One guest `Vp9DecoderType` or `Av1DecoderType`.
///
/// VP9 packets go through libvpx. AV1 packets go through libavcodec.
#[derive(Debug)]
pub struct VideoDecoder {
    pub key: u64,
    pub kind: Kind,
    pub phase: Phase,
    pub slots: [Slot; SLOTS],
    pub(crate) last: Slot,
    // Most recently published AV1 pixels survive release/reacquire. Update
    // this whenever a new picture replaces any slot, not at reservation time.
    pub(crate) av1_last_slot: Option<usize>,
    pub(crate) queue: std::collections::VecDeque<Packet>,
    pub(crate) sequence: u32,
    pub width: u16,
    pub height: u16,
    pub(crate) index: u8,
    pub(crate) vp9: Option<crate::vp9_decode::Engine>,
    pub(crate) av1: Option<crate::av1_worker::Engine>,
}

impl VideoDecoder {
    pub fn new(key: u64, kind: Kind) -> Self {
        Self {
            key,
            kind,
            phase: Phase::Unused,
            slots: std::array::from_fn(|_| Slot::empty()),
            last: Slot::empty(),
            av1_last_slot: None,
            queue: std::collections::VecDeque::new(),
            sequence: 0,
            width: 0,
            height: 0,
            index: 0,
            vp9: None,
            av1: None,
        }
    }

    pub fn can_submit(&self) -> bool {
        self.queue.len() < QUEUED
    }

    pub fn sequence(&self) -> u32 {
        self.sequence
    }
}

/// At most [`DECODERS`] live decoders.
#[derive(Debug)]
pub struct Registry {
    pub decoders: [Option<VideoDecoder>; DECODERS],
}

impl Registry {
    pub fn new() -> Self {
        Self {
            decoders: std::array::from_fn(|_| None),
        }
    }
}
