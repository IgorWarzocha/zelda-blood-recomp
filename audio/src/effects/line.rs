//! Ryujinx.Audio delay timing, via MacNativeGames audio_effects.c (MIT).

use crate::reverb::samples;

#[derive(Clone, Debug, Default)]
pub(super) struct Line {
    pub data: Vec<f32>,
    pub max: usize,
    pub count: usize,
    at: usize,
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
}
