//! Ryujinx.Audio Reverb3d network, via MacNativeGames audio_reverb.c (MIT).
use super::{
    Param,
    delay::{Delay, samples},
};
use crate::Error;

const FDN_MIN: [f32; 4] = [5.0, 6.0, 13.0, 14.0];
const FDN_MAX: [f32; 4] = [45.704, 82.782, 149.94, 271.58];
const AP1: [f32; 4] = [17.0, 13.0, 9.0, 7.0];
const AP2: [f32; 4] = [19.0, 11.0, 10.0, 6.0];
const EARLY_TIME: [f32; 20] = [
    0.017136, 0.059154, 0.16173, 0.39019, 0.42526, 0.45541, 0.68974, 0.74591, 0.83384, 0.8595, 0.0,
    0.075024, 0.16879, 0.2999, 0.33744, 0.3719, 0.59901, 0.71674, 0.81786, 0.85166,
];
const EARLY_GAIN: [f32; 20] = [
    0.67096, 0.61027, 1.0, 0.35680, 0.68361, 0.65978, 0.51939, 0.24712, 0.45945, 0.45021, 0.64196,
    0.54879, 0.92925, 0.38270, 0.72867, 0.69794, 0.5464, 0.24563, 0.45214, 0.44042,
];

#[derive(Clone, Debug)]
pub(super) struct Network {
    fdn: [Delay; 4],
    allpass1: [Delay; 4],
    allpass2: [Delay; 4],
    pre: Delay,
    center: Delay,
    early_time: [usize; 20],
    reflection_time: usize,
    pre_previous: f32,
    pre_gain: f32,
    pre_target: f32,
    early_gain: f32,
    late_gain: f32,
    diffusion: f32,
    direct: [f32; 4],
    current: [f32; 4],
    output: [f32; 4],
    history: [f32; 4],
}

fn gain10(x: f32) -> f32 {
    if x >= 0.0 {
        1.0
    } else if x <= -5.3 {
        0.0
    } else {
        10.0_f32.powf(x)
    }
}
fn radians(x: f32) -> f32 {
    x * std::f32::consts::PI / 180.0
}

fn validate(p: &Param) -> Result<(), Error> {
    let finite = [
        p.room_hf,
        p.hf_reference,
        p.decay_time,
        p.hf_decay_ratio,
        p.room_gain,
        p.reflections_gain,
        p.reverb_gain,
        p.diffusion,
        p.reflection_delay,
        p.reverb_delay,
        p.density,
        p.dry_gain,
    ];
    if !matches!(p.channels, 1 | 2 | 4 | 6)
        || !(1000..=192000).contains(&p.sample_rate)
        || !finite.iter().all(|v| v.is_finite())
        || p.decay_time <= 0.0
        || p.hf_decay_ratio <= 0.0
        || !(0.0..=100.0).contains(&p.density)
        || p.reflection_delay < 0.0
        || p.reverb_delay < 0.0
        || p.reflection_delay + p.reverb_delay > 0.4
    {
        return Err(Error::Rejected("invalid reverb3d parameters"));
    }
    Ok(())
}

impl Network {
    pub fn new(p: &Param) -> Result<Self, Error> {
        validate(p)?;
        let khz = p.sample_rate / 1000;
        let mut s = Self {
            fdn: std::array::from_fn(|i| Delay::new(khz, FDN_MAX[i])),
            allpass1: std::array::from_fn(|i| Delay::new(khz, AP1[i])),
            allpass2: std::array::from_fn(|i| Delay::new(khz, AP2[i])),
            pre: Delay::new(khz, 400.0),
            center: Delay::new(khz, 5.0),
            early_time: [0; 20],
            reflection_time: 0,
            pre_previous: 0.0,
            pre_gain: 0.0,
            pre_target: 0.0,
            early_gain: 0.0,
            late_gain: 0.0,
            diffusion: 0.0,
            direct: [0.0; 4],
            current: [0.0; 4],
            output: [0.0; 4],
            history: [0.0; 4],
        };
        s.update(p)?;
        Ok(s)
    }
    pub fn update(&mut self, p: &Param) -> Result<(), Error> {
        validate(p)?;
        let khz = p.sample_rate / 1000;
        self.history = [0.0; 4];
        self.pre_previous = 0.0;
        self.early_gain = gain10((p.room_gain + p.reflections_gain).min(5000.0) / 2000.0);
        self.late_gain = gain10((p.room_gain + p.reverb_gain).min(5000.0) / 2000.0);
        let hf = gain10(p.room_hf / 2000.0);
        if hf < 1.0 {
            let a = 1.0 - hf;
            let b = 2.0 - 2.0 * hf * radians(256.0 * p.hf_reference / p.sample_rate as f32).cos();
            self.pre_gain = (b - (b * b - 4.0 * a * a).sqrt()) / (2.0 * a);
            self.pre_target = 1.0 - self.pre_gain;
        } else {
            self.pre_gain = 0.0;
            self.pre_target = 1.0;
        }
        self.reflection_time = samples(khz, 1000.0 * (p.reflection_delay + p.reverb_delay));
        self.diffusion = 0.6 * p.diffusion * 0.01;
        for i in 0..4 {
            self.fdn[i].set(samples(
                khz,
                FDN_MIN[i] + p.density / 100.0 * (FDN_MAX[i] - FDN_MIN[i]),
            ))?;
            let n = (self.fdn[i].delay + self.allpass1[i].delay + self.allpass2[i].delay) as f32;
            let a = -60.0 * n / (p.decay_time * p.sample_rate as f32);
            let b = a / p.hf_decay_ratio;
            let angle = radians(128.0 * 0.5 * p.hf_reference / p.sample_rate as f32);
            let c = angle.cos() / angle.sin();
            let d = gain10((b - a) / 40.0);
            let e = gain10((b + a) / 40.0) * 0.7071;
            self.direct[i] = e * (d * c + 1.0) / (c + d);
            self.current[i] = e * (1.0 - d * c) / (c + d);
            self.output[i] = (c - d) / (c + d);
            if ![self.direct[i], self.current[i], self.output[i]]
                .iter()
                .all(|value| value.is_finite())
            {
                return Err(Error::Rejected("invalid reverb3d filter coefficients"));
            }
        }
        for (i, time) in EARLY_TIME.iter().enumerate() {
            let n = samples(
                khz,
                p.reflection_delay * 1000.0 + time * 1000.0 * (p.reverb_delay * 0.9998 + 0.02),
            );
            self.early_time[i] = n.min(self.pre.cap);
        }
        Ok(())
    }
    pub fn process(&mut self, p: &Param, input: &[f32; 6], output: &mut [f32; 6]) {
        let channels = p.channels as usize;
        let map = match channels {
            1 => [0; 20],
            2 => [0, 0, 0, 1, 1, 1, 1, 0, 0, 0, 1, 1, 1, 0, 0, 0, 0, 1, 1, 1],
            4 => [0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 1, 1, 1, 0, 0, 0, 0, 3, 3, 3],
            _ => [4, 5, 0, 5, 0, 5, 1, 5, 1, 5, 1, 5, 1, 5, 2, 5, 2, 5, 2, 5],
        };
        let tap = self.pre.tap(self.reflection_time);
        let mut early = [0.0; 6];
        for i in 0..20 {
            let x = self.pre.tap(self.early_time[i]) * EARLY_GAIN[i];
            early[map[i]] += x;
            if channels == 6 {
                early[map[i]] += x;
            }
        }
        let sum = input[..channels].iter().sum::<f32>();
        self.pre_previous = sum * self.pre_target + self.pre_previous * self.pre_gain;
        self.pre.update(self.pre_previous);
        let mut fb = [0.0; 4];
        for (i, value) in fb.iter_mut().enumerate() {
            let x = self.fdn[i].read();
            *value = x * self.direct[i] + self.history[i];
            self.history[i] = x * self.current[i] + *value * self.output[i];
        }
        let feedback = [fb[2] + fb[1], -fb[0] - fb[3], fb[0] - fb[3], fb[1] - fb[2]];
        let mut v = [0.0; 4];
        for i in 0..4 {
            let first =
                self.allpass1[i].allpass(tap * self.late_gain + feedback[i], self.diffusion);
            v[i] = self.allpass2[i].allpass(first, -0.9 * self.diffusion);
            self.fdn[i].update(v[i]);
        }
        for c in 0..channels {
            if channels == 6 && c == 4 {
                output[c] += early[c] * self.early_gain
                    + self.center.update((v[2] - v[3]) * 0.5)
                    + input[c] * p.dry_gain;
            } else {
                output[c] = early[c] * self.early_gain
                    + v[if c == 5 { 3 } else { c }]
                    + input[c] * p.dry_gain;
            }
        }
        if channels == 1 {
            output[0] += v[1];
        }
    }
}
