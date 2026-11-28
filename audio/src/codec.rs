//! `nn::codec` VP9 and AV1 buffer decoders.
//!
//! OoT movies are AV1. The guest demuxer stays in guest code. Submit, acquire,
//! and NV12 reads follow `ov_codec.c`. VP9 pictures come from libvpx. AV1
//! pictures come from libavcodec.

mod flow;
mod nv12;

use std::sync::Arc;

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

// Stable decoder slots supply the decoder component of guest fence tokens.
impl Registry {
    pub fn new() -> Self {
        Self {
            decoders: std::array::from_fn(|_| None),
        }
    }

    pub fn initialize(
        &mut self,
        key: u64,
        kind: Kind,
        width: u16,
        height: u16,
    ) -> Result<(), Error> {
        if key == 0 {
            return Err(Error::InvalidArgument);
        }
        let index = self
            .decoders
            .iter()
            .position(|slot| slot.as_ref().is_some_and(|decoder| decoder.key == key))
            .or_else(|| self.decoders.iter().position(Option::is_none))
            .ok_or(Error::Rejected("codec: more than four live video decoders"))?;
        let mut decoder = VideoDecoder::new(key, kind);
        decoder.index = index as u8;
        decoder.init(width, height)?;
        self.decoders[index] = Some(decoder);
        Ok(())
    }

    pub fn get(&self, key: u64) -> Result<&VideoDecoder, Error> {
        self.decoders
            .iter()
            .flatten()
            .find(|decoder| decoder.key == key)
            .ok_or(Error::Rejected("codec: unknown decoder"))
    }

    pub fn get_mut(&mut self, key: u64) -> Result<&mut VideoDecoder, Error> {
        self.decoders
            .iter_mut()
            .flatten()
            .find(|decoder| decoder.key == key)
            .ok_or(Error::Rejected("codec: unknown decoder"))
    }

    pub fn finalize(&mut self, key: u64) -> Result<(), Error> {
        let index = self
            .decoders
            .iter()
            .position(|slot| slot.as_ref().is_some_and(|decoder| decoder.key == key))
            .ok_or(Error::Rejected("codec: unknown decoder"))?;
        self.decoders[index] = None;
        Ok(())
    }
}

// Immutable picture ownership across worker, guest slot and unlocked readers.
enum Storage {
    Owned(Vec<u8>),
    Mapped(crate::av1_ffmpeg::PublishedBuffer),
}

#[derive(Clone)]
pub struct Pixels(Arc<Storage>);

impl Pixels {
    pub fn as_slice(&self) -> &[u8] {
        match &*self.0 {
            Storage::Owned(bytes) => bytes,
            Storage::Mapped(lease) => lease.as_slice(),
        }
    }

    pub(crate) fn mapped(lease: crate::av1_ffmpeg::PublishedBuffer) -> Self {
        Self(Arc::new(Storage::Mapped(lease)))
    }
}

impl From<Vec<u8>> for Pixels {
    fn from(bytes: Vec<u8>) -> Self {
        Self(Arc::new(Storage::Owned(bytes)))
    }
}

impl std::ops::Deref for Pixels {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        self.as_slice()
    }
}

impl std::fmt::Debug for Pixels {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pixels")
            .field("bytes", &self.len())
            .finish()
    }
}

impl PartialEq for Pixels {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.as_slice() == other.as_slice()
    }
}
impl Eq for Pixels {}
