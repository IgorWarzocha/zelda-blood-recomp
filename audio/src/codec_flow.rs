//! Submit, acquire, and flush. `ov_vp9_submit`, `ov_vp9_acquire`, `decode_into`.

use crate::Error;
use crate::codec::{Packet, QUEUED, Slot, SlotState, VideoDecoder, fence_token};
use crate::codec_nv12;
use crate::picture::{I420, i420_to_nv12};

impl VideoDecoder {
    pub fn init(&mut self, width: u16, height: u16) -> Result<(), Error> {
        let key = self.key;
        let kind = self.kind;
        let index = self.index;
        *self = Self::new(key, kind);
        self.index = index;
        self.width = width;
        self.height = height;
        self.phase = crate::codec::Phase::Live;
        match kind {
            crate::codec::Kind::Av1 => self.av1 = Some(crate::av1_worker::Engine::open()?),
            crate::codec::Kind::Vp9 => {
                self.vp9 = Some(crate::vp9_decode::Engine::open(
                    u32::from(width),
                    u32::from(height),
                    2,
                )?)
            }
        }
        Ok(())
    }

    pub fn register(&mut self, index: u32, pool: u64) -> Result<(), Error> {
        let Some(slot) = self.slots.get_mut(index as usize) else {
            return Err(Error::Rejected("codec slot"));
        };
        slot.pool = pool;
        slot.state = SlotState::Free;
        Ok(())
    }

    pub fn flush(&mut self) -> Result<(), Error> {
        self.queue.clear();
        if let Some(engine) = self.av1.as_mut() {
            engine.flush()?;
            self.av1_last_slot = None;
            self.last = Slot::empty();
        }
        Ok(())
    }

    /// Keep exclusive decoder ownership between this probe and submit.
    pub fn can_submit_without_wait(&self) -> bool {
        if self.phase != crate::codec::Phase::Live {
            return true;
        }
        if self.kind != crate::codec::Kind::Av1 {
            return !self.queue.is_empty() || oldest_wait(self).is_none();
        }
        if self.queue.len() >= QUEUED {
            return true;
        }
        let waiting = self
            .slots
            .iter()
            .filter(|slot| slot.state == SlotState::Waiting)
            .count();
        // No reservation means drain only feeds the bounded input queue.
        // Otherwise retain enough completed pictures for every reservation;
        // this decoder alone can consume them or flush their generation.
        waiting == 0
            || self
                .av1
                .as_ref()
                .is_some_and(|engine| engine.pictures_ready(waiting).unwrap_or(false))
    }

    pub fn submit(&mut self, packet: Packet) -> Result<(), Error> {
        if self.phase != crate::codec::Phase::Live {
            return Err(Error::Rejected("codec decoder is not live"));
        }
        let waiting = self.queue.is_empty().then(|| oldest_wait(self)).flatten();
        if waiting.is_none() || self.kind == crate::codec::Kind::Av1 {
            if self.queue.len() >= QUEUED {
                return Err(Error::NotReady);
            }
            self.queue.push_back(packet);
            if self.kind == crate::codec::Kind::Av1 {
                pump(self)?;
            }
            return Ok(());
        }
        decode_into(self, waiting.unwrap(), packet)
    }

    /// None leaves reservations untouched and requires the blocking path.
    pub fn try_acquire(&mut self) -> Option<Result<u32, Error>> {
        if !self
            .slots
            .iter()
            .any(|slot| slot.pool != 0 && slot.state == SlotState::Free)
        {
            return Some(Err(Error::NotReady));
        }
        let engine = self.av1.as_ref()?;
        let waiting = self
            .slots
            .iter()
            .filter(|slot| slot.state == SlotState::Waiting)
            .count();
        match engine.pictures_ready(waiting + 1) {
            // This decoder exclusively consumes worker output and owns flush.
            // Between this check and acquire, the worker can only add pictures.
            Ok(true) => Some(self.acquire()),
            Ok(false) | Err(_) => None,
        }
    }

    pub fn acquire(&mut self) -> Result<u32, Error> {
        let found = self
            .slots
            .iter()
            .position(|slot| slot.pool != 0 && slot.state == SlotState::Free);
        let Some(index) = found else {
            return Err(Error::NotReady);
        };
        let slot = &mut self.slots[index];
        slot.state = SlotState::Waiting;
        slot.sequence = self.sequence;
        self.sequence = self.sequence.wrapping_add(1);
        slot.end_of_stream = false;
        if self.kind == crate::codec::Kind::Av1 {
            pump(self)?;
        } else {
            drain_vp9(self)?;
        }
        Ok(index as u32)
    }

    pub fn fence(&self, buffer: u32) -> u32 {
        fence_token(self.index, buffer as u8)
    }

    pub fn release(&mut self, buffer: u32) -> Result<(), Error> {
        let slot = self
            .slots
            .get_mut(buffer as usize)
            .ok_or(Error::Rejected("codec slot"))?;
        slot.state = SlotState::Free;
        Ok(())
    }

    pub fn read_nv12(
        &self,
        slot: usize,
        x: u16,
        y: u16,
        width: u16,
        height: u16,
        luma: &mut [u8],
        luma_pitch: usize,
        chroma: &mut [u8],
        chroma_pitch: usize,
    ) -> Result<(), Error> {
        codec_nv12::read(
            self,
            slot,
            x,
            y,
            width,
            height,
            luma,
            luma_pitch,
            chroma,
            chroma_pitch,
        )
    }
}

fn oldest_wait(decoder: &VideoDecoder) -> Option<usize> {
    let mut best: Option<usize> = None;
    for (index, slot) in decoder.slots.iter().enumerate() {
        if slot.state != SlotState::Waiting {
            continue;
        }
        best = Some(match best {
            Some(current)
                if (slot.sequence.wrapping_sub(decoder.slots[current].sequence) as i32) >= 0 =>
            {
                current
            }
            _ => index,
        });
    }
    best
}

fn pump(decoder: &mut VideoDecoder) -> Result<(), Error> {
    if decoder.kind == crate::codec::Kind::Av1 {
        pump_av1(decoder)
    } else {
        drain_vp9(decoder)
    }
}

fn drain_vp9(decoder: &mut VideoDecoder) -> Result<(), Error> {
    loop {
        let Some(slot) = oldest_wait(decoder) else {
            break;
        };
        let Some(packet) = decoder.queue.pop_front() else {
            break;
        };
        decode_into(decoder, slot, packet)?;
    }
    Ok(())
}

fn pump_av1(decoder: &mut VideoDecoder) -> Result<(), Error> {
    let waiting = decoder
        .slots
        .iter()
        .filter(|slot| slot.state == SlotState::Waiting)
        .count();
    let mut engine = decoder
        .av1
        .take()
        .ok_or(Error::Rejected("codec decoder is not live"))?;
    let frames = engine.drain(waiting, &mut decoder.queue);
    let late_eos = engine.take_late_eos();
    decoder.av1 = Some(engine);
    for frame in frames? {
        let slot = oldest_wait(decoder).ok_or(Error::Rejected(
            "codec: decoded AV1 picture has no reserved slot",
        ))?;
        // The worker completed this display-order picture. Retain its immutable
        // CPU bytes or mapped lease; only now may its guest fence pass.
        decoder.slots[slot].nv12 = frame.nv12;
        decoder.slots[slot].width = frame.width;
        decoder.slots[slot].height = frame.height;
        fill(&mut decoder.slots[slot], frame.pts, frame.end);
        decoder.av1_last_slot = Some(slot);
    }
    if late_eos {
        let slot = decoder.av1_last_slot.ok_or(Error::Rejected(
            "codec: AV1 end of movie without published pixels",
        ))?;
        // The guest may already have read/released the final picture. Changing
        // its old properties cannot complete the next output fence. Reuse the
        // real final picture for the terminal output, just as for empty VP9
        // EOS. Reservations/releases preserve pixels; every new publication
        // updates av1_last_slot. Retain those exact pixels for this terminal
        // reservation without changing any already-observed slot metadata.
        decoder.last = decoder.slots[slot].clone();
        decoder.last.end_of_stream = true;
    }
    if decoder.last.end_of_stream {
        if let Some(slot) = oldest_wait(decoder) {
            let terminal = std::mem::replace(&mut decoder.last, Slot::empty());
            decoder.slots[slot].nv12 = terminal.nv12;
            decoder.slots[slot].width = terminal.width;
            decoder.slots[slot].height = terminal.height;
            fill(&mut decoder.slots[slot], terminal.pts_ns, true);
            decoder.av1_last_slot = Some(slot);
        }
    }
    Ok(())
}

fn decode_into(decoder: &mut VideoDecoder, slot: usize, packet: Packet) -> Result<(), Error> {
    if decoder.kind == crate::codec::Kind::Vp9 && !packet.data.is_empty() {
        let shown = match decoder.vp9.as_mut() {
            Some(engine) => engine.decode(&packet.data)?,
            None => return Err(Error::Rejected("codec: VP9 decoder is not live")),
        };
        return match shown {
            crate::vp9_decode::Shown::Picture(picture) => publish(
                decoder,
                slot,
                Some(&picture),
                packet.pts_ns,
                packet.end_of_stream,
            ),
            crate::vp9_decode::Shown::Empty | crate::vp9_decode::Shown::Failed => {
                publish(decoder, slot, None, packet.pts_ns, packet.end_of_stream)
            }
        };
    }
    publish(decoder, slot, None, packet.pts_ns, packet.end_of_stream)
}

fn publish(
    decoder: &mut VideoDecoder,
    slot: usize,
    shown: Option<&I420>,
    pts: i64,
    end: bool,
) -> Result<(), Error> {
    if let Some(picture) = shown {
        let nv12: crate::codec::Pixels = i420_to_nv12(picture).into();
        // AV1 publishes through pump_av1. VP9 keeps its last real picture for
        // an EOS packet that shows no new picture.
        if decoder.kind == crate::codec::Kind::Vp9 {
            decoder.last.nv12 = nv12.clone();
            decoder.last.width = picture.width;
            decoder.last.height = picture.height;
        }
        decoder.slots[slot].nv12 = nv12;
        decoder.slots[slot].width = picture.width;
        decoder.slots[slot].height = picture.height;
        fill(&mut decoder.slots[slot], pts, end);
        return Ok(());
    }
    if end && !decoder.last.nv12.is_empty() {
        decoder.slots[slot].nv12 = decoder.last.nv12.clone();
        decoder.slots[slot].width = decoder.last.width;
        decoder.slots[slot].height = decoder.last.height;
        fill(&mut decoder.slots[slot], pts, true);
        return Ok(());
    }
    if end {
        return Err(Error::Rejected(
            "codec: end of movie without a decoded picture",
        ));
    }
    Ok(())
}

fn fill(slot: &mut Slot, pts: i64, end: bool) {
    slot.state = SlotState::Filled;
    slot.pts_ns = pts;
    slot.end_of_stream = end;
}
