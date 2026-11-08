//! Submit, acquire, and flush. `ov_vp9_submit`, `ov_vp9_acquire`, `decode_into`.

use crate::codec::{fence_token, Packet, Slot, SlotState, VideoDecoder, QUEUED};
use crate::codec_nv12;
use crate::picture::{i420_to_nv12, I420};
use crate::Error;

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
            crate::codec::Kind::Av1 => self.av1 = Some(crate::av1_decode::Engine::open()?),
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
        self.staged.clear();
        if let Some(engine) = self.av1.as_mut() {
            engine.flush();
        }
        Ok(())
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
        if let Some(slot) = self.slots.get_mut(buffer as usize) {
            if slot.state != SlotState::Free {
                slot.state = SlotState::Free;
            }
        }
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
    if decoder.kind == crate::codec::Kind::Av1 && decoder.staged.is_empty() {
        return pump_av1(decoder);
    }
    while let Some(slot) = oldest_wait(decoder) {
        let Some(packet) = decoder.queue.pop_front() else {
            break;
        };
        if decoder.staged.is_empty() && !packet.end_of_stream {
            decoder.queue.push_front(packet);
            break;
        }
        decode_into(decoder, slot, packet)?;
    }
    Ok(())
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
    decoder.av1 = Some(engine);
    for frame in frames? {
        let Some(slot) = oldest_wait(decoder) else {
            break;
        };
        publish(decoder, slot, Some(&frame.image), frame.pts, frame.end)?;
    }
    Ok(())
}

fn decode_into(decoder: &mut VideoDecoder, slot: usize, packet: Packet) -> Result<(), Error> {
    if let Some(picture) = decoder.staged.pop_front() {
        return publish(
            decoder,
            slot,
            Some(&picture),
            packet.pts_ns,
            packet.end_of_stream,
        );
    }
    if decoder.kind == crate::codec::Kind::Vp9 && !packet.data.is_empty() {
        let shown = match decoder.vp9.as_mut() {
            Some(engine) => engine.decode(&packet.data)?,
            None => crate::vp9_decode::Shown::Empty,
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
        let nv12 = i420_to_nv12(picture);
        decoder.slots[slot].nv12 = nv12.clone();
        decoder.slots[slot].width = picture.width;
        decoder.slots[slot].height = picture.height;
        decoder.last.nv12 = nv12;
        decoder.last.width = picture.width;
        decoder.last.height = picture.height;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::{Kind, VideoDecoder};
    use crate::picture::I420;

    #[test]
    fn vp9_submit_fills_the_reserved_slot() {
        let mut decoder = VideoDecoder::new(1, Kind::Vp9);
        decoder.init(2, 2).unwrap();
        decoder.register(0, 9).unwrap();
        assert_eq!(decoder.acquire().unwrap(), 0);
        decoder.show(I420::solid(2, 2, 4, 5, 6));
        decoder
            .submit(Packet {
                pts_ns: 10,
                end_of_stream: false,
                data: vec![1],
            })
            .unwrap();
        let mut luma = [0u8; 4];
        let mut chroma = [0u8; 2];
        decoder
            .read_nv12(0, 0, 0, 2, 2, &mut luma, 2, &mut chroma, 2)
            .unwrap();
        assert_eq!(luma, [4, 4, 4, 4]);
        assert_eq!(chroma, [5, 6]);
    }
}
