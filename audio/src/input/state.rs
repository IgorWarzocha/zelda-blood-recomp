use super::{Result, ResultCode as Code, device::Stream, ring::Ring};

#[derive(Clone, Copy, Debug)]
pub struct Parameters {
    pub format: u32,
    pub channels: u32,
    pub rate: u32,
    pub frames: u32,
    pub prefill: u32,
    pub flags: u32,
}
impl Parameters {
    pub fn supported(self) -> bool {
        matches!(self.format, 2 | 5)
            && (1..=2).contains(&self.channels)
            && (8000..=48000).contains(&self.rate)
            && self.prefill == 0
            && self.flags == 0
    }
}
pub(super) struct State {
    pub ring: Ring,
    pub device: u32,
    pub stream: Option<Stream>,
    pub engaged: bool,
    pub faulted: bool,
    pub closing: bool,
    pub gain: f32,
    pub rate: u32,
    pub threshold: Option<u32>,
}
impl State {
    pub fn open(&mut self, p: Parameters) -> Result<()> {
        if self.stream.is_some() {
            return Err(Code::FAILED);
        }
        if !p.supported() {
            return Err(Code::UNSUPPORTED);
        }
        self.ring
            .configure(p.frames, p.channels * if p.format == 2 { 2 } else { 4 })?;
        self.stream = Some(Stream::open(self.device, p.format, p.channels, p.rate)?);
        self.rate = p.rate;
        self.gain = 1.0;
        self.faulted = false;
        self.threshold = None;
        Ok(())
    }
    pub fn phase(&self) -> u32 {
        if self.stream.is_none() || self.faulted {
            0
        } else if self.engaged {
            2
        } else {
            1
        }
    }
    pub fn engage(&mut self, start: bool) -> Result<()> {
        if self.faulted {
            return Err(Code::FAILED);
        }
        let stream = self.stream.as_mut().ok_or(Code::FAILED)?;
        if !Stream::connected(self.device) {
            return Err(Code::NOT_FOUND);
        }
        if self.engaged != start {
            stream.engage(start)?;
            self.engaged = start;
        }
        Ok(())
    }
    pub fn close(&mut self) {
        self.stream = None;
        self.engaged = false;
        self.threshold = None;
    }
    pub fn fault(&mut self) {
        self.faulted = true;
        self.engaged = false;
        if let Some(stream) = &mut self.stream {
            let _ = stream.engage(false);
        }
        self.ring.fault();
    }
    pub fn pump(&mut self) -> Result<bool> {
        if self.stream.is_none() || self.faulted {
            return Ok(false);
        }
        if !Stream::connected(self.device) {
            return Err(Code::NOT_FOUND);
        }
        let mut filled = self.ring.filled()?;
        if self.engaged {
            let stream = self.stream.as_mut().ok_or(Code::FAILED)?;
            let width = self.ring.frame_bytes as usize;
            let mut frames = stream.available()? / width;
            let mut scratch = [0u8; 4096];
            while frames > self.rate as usize / 4 {
                let count = (frames - self.rate as usize / 4).min(scratch.len() / width);
                let got = stream.read(&mut scratch[..count * width])?;
                if got % width != 0 {
                    return Err(Code::FAILED);
                }
                if got == 0 {
                    break;
                }
                frames -= got / width;
                self.ring.discarded((got / width) as u32)?;
            }
            frames = frames.min((self.ring.slots - 1 - filled) as usize);
            while frames > 0 {
                let count = frames.min(scratch.len() / width);
                let got = stream.read(&mut scratch[..count * width])?;
                if got == 0 {
                    break;
                }
                self.ring.publish(&scratch[..got])?;
                let n = got / width;
                frames -= n;
                filled += n as u32;
            }
        }
        Ok(self.threshold.is_some_and(|threshold| filled >= threshold))
    }
}
