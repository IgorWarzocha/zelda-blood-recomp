//! Ryujinx.Audio delay timing, via MacNativeGames audio_effects.c (MIT).

#[derive(Clone, Debug, Default)]
pub(super) struct Line {
    pub data: Vec<f32>,
    pub max: usize,
    pub count: usize,
    at: usize,
}

pub(super) fn samples(rate: u32, ms: f32) -> usize {
    (rate as f32 * ms).round_ties_even() as usize
}

pub(super) fn gain10(x: f32) -> f32 {
    if x >= 0.0 {
        1.0
    } else if x <= -5.3 {
        0.0
    } else {
        10.0_f32.powf(x)
    }
}

impl Line {
    pub fn new(rate: u32, ms: f32) -> Self {
        let max = samples(rate, ms);
        Self {
            data: vec![0.0; max + 1],
            max,
            count: max,
            at: 0,
        }
    }
    pub fn set(&mut self, count: usize) {
        self.count = count.min(self.max);
        self.at = 0;
    }
    pub fn read(&self) -> f32 {
        self.data[self.at]
    }
    pub fn update(&mut self, value: f32) -> f32 {
        let old = self.read();
        self.data[self.at] = value;
        self.at += 1;
        // Deliberately count-1, not the allocation length: reference timing.
        if self.at >= self.count.saturating_sub(1) {
            self.at = 0;
        }
        old
    }
    pub fn tap(&self, sample: usize, offset: i32) -> f32 {
        let mut at = self.at as i64 - sample as i64 - i64::from(offset);
        if at < 0 {
            at += self.count as i64;
        }
        self.data[usize::try_from(at).expect("validated effect delay tap")]
    }
}
