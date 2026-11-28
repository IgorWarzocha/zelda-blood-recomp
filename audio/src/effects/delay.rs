//! Delay network from Ryujinx.Audio/MacNativeGames audio_effects.c (MIT).
use super::{DelayParam, channel_ok};
use crate::Error;
use crate::reverb::samples;

#[derive(Clone, Debug, Default)]
struct Line {
    data: Vec<f32>,
    max: usize,
    count: usize,
    at: usize,
}

impl Line {
    fn new(rate: u32, ms: f32) -> Self {
        let max = samples(rate, ms);
        Self {
            data: vec![0.0; max + 1],
            max,
            count: max,
            at: 0,
        }
    }
    fn set(&mut self, count: usize) {
        self.count = count.min(self.max);
        self.at = 0;
    }
    fn read(&self) -> f32 {
        self.data[self.at]
    }
    fn update(&mut self, value: f32) -> f32 {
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

#[derive(Clone, Debug)]
pub(super) struct Delay {
    pub param: DelayParam,
    lines: [Line; 6],
    history: [f32; 6],
}

fn validate(p: &DelayParam) -> Result<(), Error> {
    let rate = (p.sample_rate >> 14) / 1000;
    if !channel_ok(p.channels, p.channel_max)
        || !(1..=192).contains(&rate)
        || p.delay_max > 20000
        || p.delay > p.delay_max
    {
        return Err(Error::Rejected("audio delay parameters"));
    }
    Ok(())
}

impl Delay {
    pub fn new(mut param: DelayParam) -> Result<Self, Error> {
        validate(&param)?;
        let rate = (param.sample_rate >> 14) / 1000;
        let lines = std::array::from_fn(|c| {
            if c >= param.channels as usize {
                return Line::default();
            }
            let mut line = Line::new(rate, param.delay_max as f32);
            line.set(samples(rate, param.delay as f32));
            line
        });
        param.status = 0;
        Ok(Self {
            param,
            lines,
            history: [0.0; 6],
        })
    }
    pub fn update(&mut self, param: DelayParam) -> Result<(), Error> {
        validate(&param)?;
        if param.channels != self.param.channels
            || param.sample_rate != self.param.sample_rate
            || param.delay_max != self.param.delay_max
        {
            return Err(Error::Rejected("audio delay requires reset"));
        }
        // The reference changes gains only; delay length is installed on creation.
        self.param = param;
        Ok(())
    }
    pub fn process(&mut self, input: &[f32; 6]) -> [f32; 6] {
        let p = &self.param;
        let n = p.channels as usize;
        let fb = p.feedback as f32 / 16384.0;
        let spread = p.spread as f32 / 16384.0;
        let base = (1.0 - spread) * fb * 0.98;
        let cross = spread * fb * 0.98 / if n >= 4 { 2.0 } else { 1.0 };
        let lp = 0.95 * (p.lowpass as f32 / 16384.0);
        let quad = [[1, 2], [0, 3], [0, 3], [1, 2]];
        let surround = [[2, 4], [2, 5], [0, 1], [3, 3], [0, 5], [1, 4]];
        let mut d = [0.0; 6];
        for (c, value) in d.iter_mut().enumerate().take(n) {
            *value = self.lines[c].read();
        }
        let mut out = [0.0; 6];
        for c in 0..n {
            let x = input[c] * 64.0;
            let mut feedback = d[c]
                * if n == 1 || (n == 6 && c == 3) {
                    fb
                } else {
                    base
                };
            if n == 2 {
                feedback += d[1 - c] * cross;
            } else if n >= 4 && !(n == 6 && c == 3) {
                let q = if n == 4 { quad[c] } else { surround[c] };
                feedback += (d[q[0]] + d[q[1]]) * cross;
            }
            let v = x * (p.in_gain as f32 / 16384.0) + feedback;
            let z = lp * self.history[c] + v * (1.0 - lp);
            self.history[c] = z;
            self.lines[c].update(z);
            out[c] =
                (x * (p.dry_gain as f32 / 16384.0) + d[c] * (p.out_gain as f32 / 16384.0)) / 64.0;
        }
        out
    }
}
