//! Standard reverb FDN from Ryujinx.Audio/MacNativeGames audio_effects.c (MIT).
//!
//! `Line` wraps at `count - 1`, retains samples across `set`, and reads integer taps.
//! fundsp 0.23.0 `Delay` uses another modulus and clears storage when its length
//! changes. Q14 gains and the early/late channel map stay here.
use super::{
    ReverbParam, channel_ok,
    line::{Line, gain10, samples},
};
use crate::Error;

const FDN: [[f32; 4]; 4] = [
    [53.953247, 79.192566, 116.238770, 130.615295],
    [53.953247, 79.192566, 116.238770, 170.615295],
    [5.0, 10.0, 5.0, 10.0],
    [47.03, 71.0, 103.0, 170.0],
];
const DECAY: [[f32; 4]; 4] = [
    [7.0, 9.0, 13.0, 17.0],
    [7.0, 9.0, 13.0, 17.0],
    [1.0; 4],
    [7.0, 7.0, 13.0, 9.0],
];
const EARLY_TIME: [[f32; 10]; 5] = [
    [0.0, 3.5, 2.8, 3.9, 2.7, 13.4, 7.9, 8.4, 9.9, 12.0],
    [0.0, 11.8, 5.5, 11.2, 10.4, 38.1, 22.2, 29.6, 21.2, 24.8],
    [0.0, 41.5, 20.5, 41.3, 0.0, 29.5, 33.8, 45.2, 46.8, 0.0],
    [33.1, 43.3, 22.8, 37.9, 14.9, 35.3, 17.9, 34.2, 0.0, 43.3],
    [0.0; 10],
];
const EARLY_GAIN: [[f32; 10]; 5] = [
    [0.70, 0.68, 0.70, 0.68, 0.70, 0.68, 0.70, 0.68, 0.68, 0.68],
    [0.70, 0.68, 0.70, 0.68, 0.70, 0.68, 0.68, 0.68, 0.68, 0.68],
    [0.50, 0.70, 0.70, 0.68, 0.50, 0.68, 0.68, 0.70, 0.68, 0.0],
    [0.93, 0.92, 0.87, 0.86, 0.94, 0.81, 0.80, 0.77, 0.76, 0.65],
    [0.0; 10],
];
const PRE: [f32; 5] = [12.5, 40.0, 50.0, 50.0, 0.0];

#[derive(Clone, Debug)]
pub(super) struct Reverb {
    pub param: ReverbParam,
    line: [Line; 10],
    history: [f32; 4],
    direct: [f32; 4],
    previous: [f32; 4],
    decay_rate: f32,
    early_time: [usize; 10],
    early_gain: [f32; 10],
    pre_time: usize,
}

fn validate(p: &ReverbParam) -> Result<(), Error> {
    if !channel_ok(p.channels, p.channel_max)
        || !(16384..=192 * 16384).contains(&p.sample_rate)
        || !(0..=4).contains(&p.early_mode)
        || !(0..=3).contains(&p.late_mode)
        || p.decay <= 0
        || p.hf_decay <= 0
        || p.pre_delay < 0
    {
        return Err(Error::Rejected("audio standard reverb parameters"));
    }
    Ok(())
}

impl Reverb {
    pub fn new(mut param: ReverbParam, revision: u32) -> Result<Self, Error> {
        validate(&param)?;
        let rate = (param.sample_rate as u32) >> 14;
        let line = std::array::from_fn(|i| {
            Line::new(
                rate,
                match i {
                    0..=3 => FDN[1][i],
                    4..=7 => DECAY[1][i - 4],
                    8 => {
                        if revision >= 3 {
                            350.0
                        } else {
                            150.0
                        }
                    }
                    _ => 5.0,
                },
            )
        });
        param.status = 0;
        let mut state = Self {
            param,
            line,
            history: [0.0; 4],
            direct: [0.0; 4],
            previous: [0.0; 4],
            decay_rate: 0.0,
            early_time: [0; 10],
            early_gain: [0.0; 10],
            pre_time: 0,
        };
        state.update(param)?;
        Ok(state)
    }
    pub fn update(&mut self, param: ReverbParam) -> Result<(), Error> {
        validate(&param)?;
        if param.channels != self.param.channels || param.sample_rate != self.param.sample_rate {
            return Err(Error::Rejected("audio reverb requires reset"));
        }
        self.param = param;
        if param.status >= 2 {
            return Ok(());
        }
        let rate = (param.sample_rate as u32) >> 14;
        let mode = param.early_mode as usize;
        for i in 0..10 {
            let n = samples(rate, EARLY_TIME[mode][i] + param.pre_delay as f32 / 16384.0);
            self.early_time[i] = n.min(self.line[8].max) + 1;
            self.early_gain[i] = EARLY_GAIN[mode][i] * (param.early_gain as f32 / 16384.0);
            // The C reference rejects an out-of-bounds tap; reject before rendering.
            if self.early_time[i] > self.line[8].count {
                return Err(Error::Rejected("audio reverb early delay tap"));
            }
        }
        if param.channels == 2 {
            self.early_gain[4] *= 0.5;
            self.early_gain[5] *= 0.5;
        }
        self.pre_time =
            samples(rate, PRE[mode] + param.pre_delay as f32 / 16384.0).min(self.line[8].max);
        let decay = param.decay as f32 / 16384.0;
        let hf = param.hf_decay as f32 / 16384.0;
        let co = ((1280.0 / rate as f32) * (std::f32::consts::PI / 180.0)).cos();
        self.decay_rate = 0.6 * (1.0 - param.coloration as f32 / 16384.0);
        for i in 0..4 {
            self.line[i].set(samples(rate, FDN[param.late_mode as usize][i]));
            self.line[4 + i].set(samples(rate, DECAY[param.late_mode as usize][i]));
            let a = -3.0 * (self.line[i].count + self.line[i + 4].count) as f32;
            let b = a / (decay * rate as f32);
            let mut c = 0.0;
            if hf < 0.995 {
                let e = gain10(((1.0 / hf - 1.0) * 2.0) / 100.0 * (b / 10.0));
                let f = 1.0 - e;
                let g = 2.0 - e * 2.0 * co;
                c = (g - (g * g - f * f * 4.0).sqrt()) / (f * 2.0);
            }
            self.direct[i] = gain10(b / 1000.0) * (1.0 - c) * 0.7071;
            self.previous[i] = c;
            self.history[i] = 0.0;
        }
        Ok(())
    }
    pub fn process(&mut self, input: &[f32; 6]) -> [f32; 6] {
        let p = &self.param;
        let n = p.channels as usize;
        let map = match n {
            1 => [0; 10],
            2 => [0, 0, 1, 1, 0, 1, 0, 0, 1, 1],
            4 => [0, 0, 1, 1, 0, 1, 2, 2, 3, 3],
            _ => [0, 0, 1, 1, 4, 4, 2, 2, 3, 3],
        };
        let mut y = [0.0; 6];
        for i in 0..10 {
            let tap = self.line[8].tap(self.early_time[i], 0) * self.early_gain[i];
            y[map[i]] += tap;
            if n == 6 {
                y[5] += tap;
            }
        }
        if n == 6 {
            y[5] *= 0.2;
        }
        let mut x = [0.0; 6];
        let mut sum = 0.0;
        for c in 0..n {
            x[c] = input[c] * 64.0;
            sum += x[c] * (p.reverb_gain as f32 / 16384.0);
        }
        self.line[8].update(sum);
        let at = self.pre_time.min(self.line[8].count - 1);
        let late = self.line[8].tap(at, -1) * (p.late_gain as f32 / 16384.0);
        let mut v = [0.0; 4];
        for (i, value) in v.iter_mut().enumerate() {
            *value = self.line[i].read() * self.direct[i] + self.history[i] * self.previous[i];
            self.history[i] = *value;
        }
        let fb = [v[2] + v[1], -v[0] - v[3], v[0] - v[3], v[1] - v[2]];
        for i in 0..4 {
            let d = self.line[4 + i].read();
            let z = fb[i] + late - self.decay_rate * d;
            v[i] = self.line[4 + i].update(z) + z * self.decay_rate;
            self.line[i].update(v[i]);
        }
        if n == 1 {
            for value in v {
                y[0] += value;
            }
        } else if n == 2 {
            for i in 0..4 {
                y[[0, 0, 1, 1][i]] += v[[2, 0, 3, 1][i]];
            }
        } else {
            for i in 0..4 {
                y[i] += v[i];
            }
            if n == 6 {
                y[5] += v[3];
                y[4] += self.line[9].update((v[2] - v[3]) * 0.5);
            }
        }
        for c in 0..n {
            y[c] = (y[c] * (p.out_gain as f32 / 16384.0) + x[c] * (p.dry_gain as f32 / 16384.0))
                / 64.0;
        }
        y
    }
}
