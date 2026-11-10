//! DelayLine3d timing from Ryujinx.Audio/MacNativeGames (MIT).
use crate::Error;

pub(super) fn samples(khz: u32, ms: f32) -> usize {
    (khz as f32 * ms).round_ties_even() as usize
}

#[derive(Clone, Debug)]
pub(super) struct Delay {
    pub cap: usize,
    pub delay: usize,
    data: Vec<f32>,
    read: usize,
    write: usize,
}

impl Delay {
    pub fn new(khz: u32, ms: f32) -> Self {
        let cap = samples(khz, ms);
        Self {
            cap,
            delay: cap,
            data: vec![0.0; cap + 1],
            read: 0,
            write: cap,
        }
    }
    pub fn set(&mut self, n: usize) -> Result<(), Error> {
        if n > self.cap {
            return Err(Error::Rejected("reverb delay exceeds capacity"));
        }
        self.delay = n;
        self.write = (self.read + n) % (self.cap + 1);
        Ok(())
    }
    pub fn read(&self) -> f32 {
        self.data[self.read]
    }
    pub fn update(&mut self, value: f32) -> f32 {
        self.data[self.write] = value;
        self.write += 1;
        let out = self.data[self.read];
        self.read += 1;
        // Reference wraps at cap, while set/tap include the cap+1 slot.
        if self.read >= self.cap {
            self.read = 0;
        }
        if self.write >= self.cap {
            self.write = 0;
        }
        out
    }
    pub fn tap(&self, at: usize) -> f32 {
        let mut i = self.write as i64 - at as i64 - 1;
        if i < 0 {
            i += self.cap as i64 + 1;
        }
        self.data[i as usize]
    }
    pub fn allpass(&mut self, x: f32, gain: f32) -> f32 {
        let v = x - gain * self.read();
        self.update(v) + gain * v
    }
}
