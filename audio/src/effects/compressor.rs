//! Linked-channel RMS compressor from Ryujinx.Audio/MacNativeGames (MIT).
//!
//! fundsp 0.23 is not this effect. It has no compressor. `limiter` is a
//! lookahead peak ceiling (`max(1, peak * 1.10)` after a delay of
//! `round(sample_rate * attack)` frames), `afollow` is three halfway-time
//! one-poles, and `Meter::Rms` is a mono smoother whose coefficient is
//! `0.5^(1/(timescale * sample_rate))`. This state machine keeps the guest
//! one-pole coefficient, linked mean square, ±1.5 dB quadratic knee, ratio
//! law, 0.08 gain hysteresis, makeup `threshold * 0.5 * (1/ratio - 1) - 3`,
//! and the statistics record.
use super::{CompressorParam, channel_ok};
use crate::Error;

#[derive(Clone, Debug)]
pub(super) struct Compressor {
    pub param: CompressorParam,
    input_mean: f32,
    gain_mean: f32,
    last_target: f32,
    last_alpha: f32,
    output_gain: f32,
    stats_min: f32,
    stats_mean: f32,
    stats_last: [f32; 6],
}

fn validate(p: &CompressorParam) -> Result<(), Error> {
    if !channel_ok(p.channels, p.channel_max)
        || !p.threshold.is_finite()
        || !(p.ratio > 0.0 && p.ratio.is_finite())
        || !(0.0..=1.0).contains(&p.input_gain)
        || !(0.0..=1.0).contains(&p.attack)
        || !(0.0..=1.0).contains(&p.release)
        || !p.output_gain.is_finite()
    {
        return Err(Error::Rejected("audio compressor parameters"));
    }
    Ok(())
}

impl Compressor {
    pub fn new(mut param: CompressorParam) -> Result<Self, Error> {
        validate(&param)?;
        param.status = 0;
        let mut state = Self {
            param,
            input_mean: 0.0,
            gain_mean: 1.0,
            last_target: 1.0,
            last_alpha: 0.0,
            output_gain: 0.0,
            stats_min: 1.0,
            stats_mean: 0.0,
            stats_last: [0.0; 6],
        };
        state.update(param)?;
        Ok(state)
    }
    pub fn update(&mut self, param: CompressorParam) -> Result<(), Error> {
        validate(&param)?;
        if param.channels != self.param.channels {
            return Err(Error::Rejected("compressor requires reset"));
        }
        self.param = param;
        if param.status < 2 {
            self.last_alpha = param.attack;
            let makeup = if param.makeup != 0 {
                param.threshold * 0.5 * (1.0 / param.ratio - 1.0) - 3.0
            } else {
                0.0
            };
            self.output_gain = 10.0_f32.powf((param.output_gain + makeup) / 20.0);
        }
        Ok(())
    }
    pub fn begin_frame(&mut self) {
        if self.param.reset_statistics != 0 {
            self.stats_min = 1.0;
            self.stats_mean = 0.0;
            self.stats_last = [0.0; 6];
        }
    }
    pub fn process(&mut self, input: &[f32; 6]) -> [f32; 6] {
        let p = &self.param;
        let n = p.channels as usize;
        let mean = input[..n].iter().map(|x| x * x).sum::<f32>() / n as f32;
        self.input_mean += p.input_gain * (mean - self.input_mean);
        let db = 10.0 * self.input_mean.max(1e-10).log10();
        let mut z = 1.0;
        if db >= p.threshold - 1.5 {
            let g = if db >= p.threshold + 1.5 {
                (1.0 / p.ratio - 1.0) * (db - p.threshold)
            } else {
                (db - p.threshold + 1.5).powi(2) * (-(1.0 - 1.0 / p.ratio) / 6.0)
            };
            z = 10.0_f32.powf(g / 20.0);
        }
        let mut target = z;
        let diff = self.last_target - z;
        let alpha = if diff > 0.08 {
            p.attack
        } else if diff < -0.08 {
            p.release
        } else {
            if (self.gain_mean - z).abs() >= 0.001 {
                target = self.last_target;
            }
            self.last_alpha
        };
        self.gain_mean += alpha * (z - self.gain_mean);
        self.last_target = target;
        self.last_alpha = alpha;
        let mut out = [0.0; 6];
        for c in 0..n {
            out[c] = input[c] * self.gain_mean * self.output_gain;
            self.stats_last[c] = input[c].abs();
        }
        self.stats_min = self.stats_min.min(self.gain_mean * self.output_gain);
        self.stats_mean = self.stats_mean.max(mean);
        out
    }
    pub fn statistics(&self, output: &mut [u8]) {
        if output.len() < 32 {
            return;
        }
        let mut stats = [0.0_f32; 8];
        stats[0] = self.stats_mean;
        stats[1] = self.stats_min;
        stats[2..].copy_from_slice(&self.stats_last);
        for (bytes, value) in output.chunks_exact_mut(4).zip(stats) {
            bytes.copy_from_slice(&value.to_le_bytes());
        }
    }
}
