//! VP9 and AV1 buffer-decoder replies from `runtime/ov_codec.c`.
//!
//! Bitstream decode is libvpx or dav1d, which this crate does not link. A
//! packet with a waiting buffer and no picture leaves the buffer waiting and
//! still returns success, which is the C reply when a packet shows nothing.
//! End of stream with no picture stops the process.

use crate::{Error, ResultCode};

pub const NOT_READY: ResultCode = ResultCode(0x1c266f);
pub const SLOTS: usize = 16;
pub const DECODERS: usize = 4;
pub const QUEUED: usize = 8;
pub const FENCE_TAG: u32 = 0xc0de_0000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SlotState {
    Free,
    Wait,
}

struct Slot {
    pool: u64,
    state: SlotState,
    seq: u32,
    width: u16,
    height: u16,
    pts: i64,
    eos: bool,
}

struct Dec {
    key: u64,
    av1: bool,
    seq: u32,
    slots: [Slot; SLOTS],
    queued: usize,
    has_picture: bool,
}

pub struct Video {
    decoders: [Option<Dec>; DECODERS],
}

impl Video {
    pub fn install() -> Self {
        Self {
            decoders: [None, None, None, None],
        }
    }

    pub fn init_vp9(&mut self, key: u64, width: u16, height: u16) -> Result<(), Error> {
        self.init(key, width, height, false)
    }

    pub fn init_vp9_transfer(
        &mut self,
        key: u64,
        width: u16,
        height: u16,
        mode: u32,
    ) -> Result<(), Error> {
        if mode != 1 {
            return Err(Error::Fatal("codec: unsupported VP9 output mode"));
        }
        self.init_vp9(key, width, height)
    }

    pub fn init_av1_transfer(
        &mut self,
        key: u64,
        width: u16,
        height: u16,
        mode: u32,
    ) -> Result<(), Error> {
        if mode != 1 {
            return Err(Error::Fatal("codec: unsupported AV1 output mode"));
        }
        self.init(key, width, height, true)
    }

    fn init(&mut self, key: u64, _width: u16, _height: u16, av1: bool) -> Result<(), Error> {
        if let Some(slot) = self
            .decoders
            .iter_mut()
            .find(|dec| dec.as_ref().is_some_and(|dec| dec.key == key))
        {
            *slot = Some(blank(key, av1));
            return Ok(());
        }
        let Some(slot) = self.decoders.iter_mut().find(|dec| dec.is_none()) else {
            return Err(Error::Fatal("codec: more than 4 video decoders"));
        };
        *slot = Some(blank(key, av1));
        Ok(())
    }

    pub fn finalize(&mut self, key: u64) -> ResultCode {
        if let Some(slot) = self
            .decoders
            .iter_mut()
            .find(|dec| dec.as_ref().is_some_and(|dec| dec.key == key))
        {
            *slot = None;
        }
        ResultCode::OK
    }

    pub fn flush(&mut self, key: u64) -> ResultCode {
        if let Some(dec) = self.get_mut(key) {
            dec.queued = 0;
        }
        ResultCode::OK
    }

    pub fn register(&mut self, key: u64, index: u32, pool: u64) -> ResultCode {
        if let Some(dec) = self.get_mut(key) {
            if (index as usize) < SLOTS {
                dec.slots[index as usize].pool = pool;
                dec.slots[index as usize].state = SlotState::Free;
            }
        }
        ResultCode::OK
    }

    pub fn submit(
        &mut self,
        key: u64,
        pts: i64,
        end: bool,
    ) -> Result<(ResultCode, Option<u32>), Error> {
        let Some(dec) = self.get_mut(key) else {
            return Ok((NOT_READY, None));
        };
        let id = dec.seq;
        if dec.av1 || oldest_wait(dec).is_none() {
            if dec.queued >= QUEUED {
                return Ok((NOT_READY, None));
            }
            dec.queued += 1;
            let _ = pts;
            return Ok((ResultCode::OK, Some(id)));
        }
        if end && !dec.has_picture {
            return Err(Error::Fatal(
                "codec: end of movie without a decoded picture",
            ));
        }
        Ok((ResultCode::OK, Some(id)))
    }

    pub fn acquire(&mut self, key: u64) -> Result<(u32, u32), ResultCode> {
        let Some(index) = self
            .decoders
            .iter()
            .position(|dec| dec.as_ref().is_some_and(|dec| dec.key == key))
        else {
            return Err(NOT_READY);
        };
        let Some(dec) = self.decoders[index].as_mut() else {
            return Err(NOT_READY);
        };
        let Some(slot) = (0..SLOTS)
            .find(|slot| dec.slots[*slot].pool != 0 && dec.slots[*slot].state == SlotState::Free)
        else {
            return Err(NOT_READY);
        };
        dec.slots[slot].state = SlotState::Wait;
        dec.slots[slot].seq = dec.seq;
        dec.seq = dec.seq.wrapping_add(1);
        if !dec.av1 {
            dec.queued = 0;
        }
        let fence = FENCE_TAG | (index as u32) << 8 | slot as u32;
        Ok((slot as u32, fence))
    }

    pub fn properties(&self, key: u64, index: u32) -> Result<(u16, u16, i64, bool), ResultCode> {
        let Some(dec) = self
            .decoders
            .iter()
            .find_map(|dec| dec.as_ref().filter(|dec| dec.key == key))
        else {
            return Err(NOT_READY);
        };
        let Some(slot) = dec.slots.get(index as usize) else {
            return Ok((0, 0, 0, false));
        };
        Ok((slot.width, slot.height, slot.pts, slot.eos))
    }

    pub fn release(&mut self, key: u64, index: u32) -> ResultCode {
        if let Some(dec) = self.get_mut(key) {
            if (index as usize) < SLOTS && dec.slots[index as usize].state != SlotState::Free {
                dec.slots[index as usize].state = SlotState::Free;
            }
        }
        ResultCode::OK
    }

    fn get_mut(&mut self, key: u64) -> Option<&mut Dec> {
        self.decoders
            .iter_mut()
            .find_map(|dec| dec.as_mut().filter(|dec| dec.key == key))
    }
}

fn blank(key: u64, av1: bool) -> Dec {
    Dec {
        key,
        av1,
        seq: 0,
        slots: std::array::from_fn(|_| Slot {
            pool: 0,
            state: SlotState::Free,
            seq: 0,
            width: 0,
            height: 0,
            pts: 0,
            eos: false,
        }),
        queued: 0,
        has_picture: false,
    }
}

fn oldest_wait(dec: &Dec) -> Option<usize> {
    let mut found: Option<usize> = None;
    for (index, slot) in dec.slots.iter().enumerate() {
        if slot.state != SlotState::Wait {
            continue;
        }
        let older = match found {
            Some(prev) => (slot.seq.wrapping_sub(dec.slots[prev].seq) as i32) < 0,
            None => true,
        };
        if older {
            found = Some(index);
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_not_ready_and_bad_output_mode() {
        let mut video = Video::install();
        assert!(video.init_av1_transfer(1, 16, 16, 0).is_err());
        video.init_vp9(1, 16, 16).unwrap();
        assert_eq!(video.submit(9, 0, false).unwrap().0, NOT_READY);
        for _ in 0..QUEUED {
            assert_eq!(video.submit(1, 0, false).unwrap().0, ResultCode::OK);
        }
        assert_eq!(video.submit(1, 0, false).unwrap().0, NOT_READY);
        for index in 0..QUEUED {
            video.register(1, index as u32, 10);
        }
        let (slot, fence) = video.acquire(1).unwrap();
        assert_eq!(slot, 0);
        assert_eq!(fence & 0xffff_0000, FENCE_TAG);
        assert_eq!(video.submit(1, 5, false).unwrap().0, ResultCode::OK);
        assert!(video.submit(1, 5, true).is_err());
        assert_eq!(video.release(1, slot), ResultCode::OK);
        assert_eq!(video.finalize(1), ResultCode::OK);
        assert_eq!(video.submit(1, 0, false).unwrap().0, NOT_READY);
    }
}
